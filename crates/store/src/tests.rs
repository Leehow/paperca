use super::*;
use std::path::PathBuf;

fn temp_db(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("paperca-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("paperca.db")
}

#[test]
fn migrations_apply_and_are_idempotent_on_reopen() {
    let path = temp_db("migrate");
    {
        let s = Store::open(&path).unwrap();
        assert_eq!(s.schema_version().unwrap(), LATEST_VERSION);
        let n: i64 = s
            .with_conn(|c| {
                Ok(c.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert!(n >= 25, "expected all tables, got {n}");
        let mode: String = s
            .with_conn(|c| Ok(c.query_row("PRAGMA journal_mode", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(mode, "wal");
        s.settings().set("k", &1).unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.schema_version().unwrap(), LATEST_VERSION);
    assert_eq!(s.settings().get::<i32>("k").unwrap(), Some(1));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn newer_schema_is_rejected() {
    let path = temp_db("toonew");
    drop(Store::open(&path).unwrap());
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA user_version = 999")
        .unwrap();
    assert!(matches!(
        Store::open(&path),
        Err(Error::SchemaTooNew { found: 999, .. })
    ));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn foreign_keys_and_checks_enforced() {
    let s = Store::open_in_memory().unwrap();
    s.with_conn(|c| {
        let fk = c.execute(
            "INSERT INTO work_authors(work_id, author_id, position) VALUES (1, 1, 0)",
            [],
        );
        assert!(fk.is_err(), "FK violation must fail");
        let chk = c.execute(
            "INSERT INTO files(path, role, first_seen, last_seen) VALUES ('/a', 'bogus', 0, 0)",
            [],
        );
        assert!(chk.is_err(), "CHECK violation must fail");
        c.execute(
            "INSERT INTO files(path, role, first_seen, last_seen) VALUES ('/a', 'managed', 0, 0)",
            [],
        )?;
        Ok(())
    })
    .unwrap();
}

#[test]
fn settings_roundtrip() {
    let s = Store::open_in_memory().unwrap();
    let st = s.settings();
    assert_eq!(st.get::<Vec<String>>("x").unwrap(), None);
    st.set("x", &vec!["a".to_string(), "b".to_string()]).unwrap();
    st.set("x", &vec!["c".to_string()]).unwrap();
    assert_eq!(st.get::<Vec<String>>("x").unwrap(), Some(vec!["c".into()]));
    st.delete("x").unwrap();
    assert_eq!(st.get::<Vec<String>>("x").unwrap(), None);
}

#[test]
fn roles_roundtrip() {
    let s = Store::open_in_memory().unwrap();
    let r = s.model_roles();
    assert_eq!(r.get(Role::Agent).unwrap(), None);
    let c = ModelChoice {
        provider_id: "openai".into(),
        model: "gpt-5".into(),
    };
    r.set(Role::Agent, &c).unwrap();
    assert_eq!(r.get(Role::Agent).unwrap(), Some(c.clone()));
    assert_eq!(r.get(Role::Bulk).unwrap(), None);
    assert_eq!(r.all().unwrap().len(), 3);
    r.clear(Role::Agent).unwrap();
    assert_eq!(r.get(Role::Agent).unwrap(), None);
}

#[test]
fn llm_usage_window() {
    let s = Store::open_in_memory().unwrap();
    let mk = |p: &str, at, tin, ok| LlmCallRecord {
        provider: p.into(),
        model: "m".into(),
        role: Some(Role::Bulk),
        purpose: "t".into(),
        tokens_in: tin,
        tokens_out: 10,
        reasoning_tokens: 5,
        latency_ms: 100,
        ok,
        error: (!ok).then(|| "boom".to_string()),
        at,
    };
    let l = s.llm_calls();
    l.record(&mk("a", 100, 1, true)).unwrap();
    l.record(&mk("a", 200, 2, true)).unwrap();
    l.record(&mk("a", 300, 4, false)).unwrap();
    l.record(&mk("b", 300, 8, true)).unwrap();
    let u = l.usage_since("a", 150).unwrap();
    assert_eq!(
        u,
        Usage {
            calls: 2,
            tokens_in: 6,
            tokens_out: 20,
            reasoning_tokens: 10
        }
    );
    assert_eq!(l.usage_since("a", 1000).unwrap(), Usage::default());
    assert_eq!(l.usage_since("a", 0).unwrap().calls, 3);
}

#[test]
fn library_settings_defaults_and_roundtrip() {
    let s = Store::open_in_memory().unwrap();
    let l = s.library();
    assert!(!l.onboarding_completed().unwrap());
    assert_eq!(l.inbox_mode().unwrap(), InboxMode::Confirm);
    assert_eq!(l.inbox_check_interval_minutes().unwrap(), 60);
    assert!(l.scan_roots().unwrap().is_empty());
    assert_eq!(l.library_root().unwrap(), None);
    l.mark_onboarding_completed().unwrap();
    l.set_library_root(std::path::Path::new("/p")).unwrap();
    l.set_scan_roots(&[PathBuf::from("/a"), PathBuf::from("/b")])
        .unwrap();
    l.set_inbox_mode(InboxMode::Auto).unwrap();
    l.set_inbox_check_interval_minutes(15).unwrap();
    assert!(l.onboarding_completed().unwrap());
    assert_eq!(l.library_root().unwrap(), Some(PathBuf::from("/p")));
    assert_eq!(l.scan_roots().unwrap().len(), 2);
    assert_eq!(l.inbox_mode().unwrap(), InboxMode::Auto);
    assert_eq!(l.inbox_check_interval_minutes().unwrap(), 15);
}

#[test]
fn migration_6_keeps_provenance_and_allows_title_search_sources() {
    let path = temp_db("mig6");
    {
        let mut c = rusqlite::Connection::open(&path).unwrap();
        for sql in &crate::migrations::MIGRATIONS[..5] {
            c.execute_batch(sql).unwrap();
        }
        c.execute_batch("PRAGMA user_version = 5").unwrap();
        let tx = c.transaction().unwrap();
        tx.execute("INSERT INTO works (id, title, created_at, updated_at) VALUES (1, 'T', 0, 0)", []).unwrap();
        tx.execute(
            "INSERT INTO field_provenance (work_id, field, value_json, source, confidence, locked, at) \
             VALUES (1, 'title', '\"T\"', 'crossref', 0.9, 1, 5)",
            [],
        )
        .unwrap();
        tx.commit().unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.schema_version().unwrap(), LATEST_VERSION);
    let d = s.works().get(1).unwrap().unwrap();
    assert_eq!(d.provenance.len(), 1);
    assert!(d.provenance[0].locked && d.provenance[0].source == "crossref");
    s.with_conn(|c| {
        for src in ["openalex_title", "crossref_title", "llm"] {
            c.execute(
                "INSERT INTO field_provenance (work_id, field, value_json, source, at) VALUES (1, 'year', '1', ?1, 0)",
                [src],
            )?;
        }
        assert!(
            c.execute(
                "INSERT INTO field_provenance (work_id, field, value_json, source, at) VALUES (1, 'year', '1', 'bogus', 0)",
                [],
            )
            .is_err()
        );
        // the cascade from works still works after the rebuild
        c.execute("DELETE FROM works WHERE id = 1", [])?;
        let n: i64 = c.query_row("SELECT COUNT(*) FROM field_provenance", [], |r| r.get(0))?;
        assert_eq!(n, 0);
        Ok(())
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// One present file holding blob `sha`, inspected without identifiers, classified as given.
fn unresolved_blob(s: &Store, sha: &str, quality: &str, cls: Option<(&str, f64, &str)>) {
    let (id, _) = s
        .files()
        .upsert_found(&FoundFileRow {
            path: format!("/docs/{sha}.pdf"),
            size: 10,
            mtime_ms: 1,
            dev: 1,
            inode: sha.len() as i64 * 100 + sha.as_bytes()[0] as i64,
            dataless: false,
            where_from: None,
            role: FileRole::Linked,
        })
        .unwrap();
    s.files().set_hash(id, sha).unwrap();
    s.pipeline()
        .mark_inspected(
            sha,
            &InspectRecord {
                page_count: 2,
                pdf_kind: "Text".into(),
                text_quality: quality.into(),
                pdf_title: None,
                identifiers_json: "{}".into(),
                pdf_info_json: "{}".into(),
                has_identifiers: false,
                ocr_pages_json: None,
            },
        )
        .unwrap();
    if let Some((label, p, by)) = cls {
        s.pipeline()
            .set_classification(
                sha,
                &ClassifyRecord {
                    label: label.into(),
                    p_paper: p,
                    confidence: 0.5,
                    decided_by: by.into(),
                    doc_type: Some("journal_article".into()),
                    version: "c1".into(),
                },
            )
            .unwrap();
    }
}

#[test]
fn extract_queue_selects_candidates_and_records_outcomes() {
    let s = Store::open_in_memory().unwrap();
    unresolved_blob(&s, "a-paper", "good", Some(("paper", 0.9, "head")));
    unresolved_blob(&s, "b-unsure-high", "poor", Some(("unsure", 0.45, "head")));
    unresolved_blob(&s, "c-unsure-low", "good", Some(("unsure", 0.3, "head")));
    unresolved_blob(&s, "d-unsure-name", "good", Some(("unsure", 0.5, "name")));
    unresolved_blob(&s, "e-scan", "empty", Some(("paper", 0.95, "identifier")));
    unresolved_blob(&s, "f-not", "good", Some(("not_paper", 0.05, "head")));
    unresolved_blob(&s, "g-unjudged", "good", None);
    let pl = s.pipeline();
    let q: Vec<String> = pl.extract_queue("x1", Some(0.4)).unwrap().into_iter().map(|t| t.sha256).collect();
    assert_eq!(q, ["a-paper", "b-unsure-high"]);
    // without an unsure threshold only papers are read
    let q: Vec<String> = pl.extract_queue("x1", None).unwrap().into_iter().map(|t| t.sha256).collect();
    assert_eq!(q, ["a-paper"]);

    let rec = |outcome, doc: Option<&str>| ExtractRecord {
        version: "x1".into(),
        outcome,
        reason: Some("r".into()),
        doc_type: doc.map(Into::into),
        p_paper: (outcome == ExtractOutcome::NotPaper).then_some(0.05),
        answer_json: Some("{}".into()),
        verified: false,
    };
    pl.set_extraction("a-paper", &rec(ExtractOutcome::Rejected, Some("thesis"))).unwrap();
    pl.set_extraction("b-unsure-high", &rec(ExtractOutcome::NotPaper, Some("not_scholarly"))).unwrap();
    assert!(pl.extract_queue("x1", Some(0.4)).unwrap().is_empty(), "same version: nothing to redo");
    assert_eq!(pl.extract_queue("x2", Some(0.4)).unwrap().len(), 2, "a new version reads them again");

    // the LLM's "not a paper" overrides the local verdict in the unresolved list
    let (_, rows) = pl.unresolved_in(0, 50, Some(UnresolvedGroup::NotPaper)).unwrap();
    let got: Vec<(&str, Option<&str>, Option<f64>)> =
        rows.iter().map(|r| (r.sha256.as_str(), r.decided_by.as_deref(), r.p_paper)).collect();
    assert_eq!(got, [("b-unsure-high", Some("llm"), Some(0.05)), ("f-not", Some("head"), Some(0.05))]);
    let b = &rows[0];
    assert_eq!(
        (b.label.as_deref(), b.doc_type.as_deref(), b.confidence),
        (Some("not_paper"), Some("not_scholarly"), None)
    );
    // a rejected extraction keeps the classify verdict and doc type
    let (_, likely) = pl.unresolved_in(0, 50, Some(UnresolvedGroup::Likely)).unwrap();
    assert_eq!(
        likely.iter().map(|r| (r.sha256.as_str(), r.doc_type.as_deref())).collect::<Vec<_>>(),
        [("e-scan", Some("journal_article")), ("a-paper", Some("journal_article"))]
    );
    // supplementary material by the LLM lands in the supplement group
    pl.set_extraction("c-unsure-low", &rec(ExtractOutcome::NotPaper, Some("supplementary_material"))).unwrap();
    let (_, supp) = pl.unresolved_in(0, 50, Some(UnresolvedGroup::Supplement)).unwrap();
    assert_eq!(supp.len(), 1);
    assert!(pl.unresolved_by_group().unwrap().contains(&("not_paper".into(), "llm".into(), 1)));
}

#[test]
fn user_verdict_hides_not_papers_and_forces_the_rest_through_extract() {
    let s = Store::open_in_memory().unwrap();
    unresolved_blob(&s, "keep", "good", Some(("unsure", 0.4, "head")));
    unresolved_blob(&s, "skip", "good", Some(("not_paper", 0.05, "head")));
    unresolved_blob(&s, "force", "good", Some(("not_paper", 0.02, "head")));
    unresolved_blob(&s, "book", "good", Some(("not_paper", 0.01, "head")));
    let pl = s.pipeline();
    assert!(!pl.set_user_verdict("missing", "paper").unwrap(), "no such blob");

    pl.set_user_verdict("skip", "not_paper").unwrap();
    let names = |g: UnresolvedGroup| {
        let (_, rows) = pl.unresolved_in(0, 50, Some(g)).unwrap();
        rows.into_iter().map(|r| r.sha256).collect::<Vec<_>>()
    };
    assert!(!names(UnresolvedGroup::NotPaper).contains(&"skip".into()));
    assert_eq!(pl.counts().unwrap().unresolved, 3, "不是论文 leaves the unresolved count");
    // A later judge version would otherwise ask again. The decision survives that.
    let again: Vec<String> = pl.classify_queue("c-new").unwrap().into_iter().map(|t| t.sha256).collect();
    assert!(!again.contains(&"skip".into()), "a rescan must not judge it again");
    assert!(again.contains(&"keep".into()));

    pl.clear_user_verdict("skip").unwrap();
    assert!(names(UnresolvedGroup::NotPaper).contains(&"skip".into()), "undo puts it back");
    assert!(pl.classify_queue("c-new").unwrap().iter().any(|t| t.sha256 == "skip"));

    // Classified "not a paper", but the user says it is one: extract reads it, classify does not.
    pl.set_extraction(
        "force",
        &ExtractRecord {
            version: "x1".into(),
            outcome: ExtractOutcome::NotPaper,
            reason: Some("llm".into()),
            doc_type: Some("not_scholarly".into()),
            p_paper: Some(0.05),
            answer_json: Some("{}".into()),
            verified: false,
        },
    )
    .unwrap();
    assert!(pl.extract_queue("x1", None).unwrap().is_empty());
    pl.set_meta_outcome("force", MetaOutcome::Unresolved, Some("title mismatch"), None, false).unwrap();
    pl.set_user_verdict("force", "paper").unwrap();
    let q = pl.extract_queue("x1", None).unwrap();
    let force = q.iter().find(|t| t.sha256 == "force").expect("user paper is a candidate");
    assert!(!force.book);
    assert_eq!(force.user_verdict.as_deref(), Some("paper"));
    assert!(pl.resolve_queue().unwrap().iter().any(|t| t.sha256 == "force"), "failed lookup is tried again");
    assert!(!pl.classify_queue("c-new").unwrap().iter().any(|t| t.sha256 == "force"));
    let (_, likely) = pl.unresolved_in(0, 50, Some(UnresolvedGroup::Likely)).unwrap();
    let row = likely.iter().find(|r| r.sha256 == "force").unwrap();
    assert_eq!(row.user_verdict.as_deref(), Some("paper"));
    assert!(row.extract_outcome.is_none(), "the old llm 'not a paper' is cleared so extract runs");

    pl.set_user_verdict("book", "book").unwrap();
    let book = pl.extract_queue("x1", None).unwrap().into_iter().find(|t| t.sha256 == "book").unwrap();
    assert!(book.book);
    assert_eq!(book.user_verdict.as_deref(), Some("book"));

    assert!(!pl.set_user_verdict("keep", "maybe").unwrap(), "only paper, book, not_paper");
    assert!(pl.user_file_state("keep").unwrap().unwrap().verdict.is_none());

    // A dismissed file with a failed lookup is not tried again; undo puts the lookup back.
    unresolved_blob(&s, "gone", "good", None);
    pl.set_meta_outcome("gone", MetaOutcome::Failed, Some("lookup failed"), None, false).unwrap();
    pl.set_user_verdict("gone", "not_paper").unwrap();
    assert!(pl.resolve_queue().unwrap().iter().all(|t| t.sha256 != "gone"));
    pl.clear_user_verdict("gone").unwrap();
    assert!(pl.resolve_queue().unwrap().iter().any(|t| t.sha256 == "gone"));

    // OCR and front matter would reopen metadata, so a dismissed scan stays out of both queues.
    unresolved_blob(&s, "scan", "empty", None);
    pl.set_user_verdict("scan", "not_paper").unwrap();
    unresolved_blob(&s, "scan2", "empty", None);
    let ocr: Vec<String> = pl.ocr_queue("o1").unwrap().into_iter().map(|t| t.sha256).collect();
    assert!(!ocr.contains(&"scan".into()));
    assert!(ocr.contains(&"scan2".into()));
    let front: Vec<String> = pl.front_queue("f1", 1).unwrap().into_iter().map(|t| t.sha256).collect();
    assert!(!front.contains(&"scan".into()));
    assert!(front.contains(&"scan2".into()));
}

#[test]
fn keywords_roundtrip_and_find_by_doi() {
    let s = Store::open_in_memory().unwrap();
    let w = s.works();
    let meta = WorkMeta {
        title: Some("T".into()),
        doi: Some("10.1/AB".into()),
        keywords: vec!["冷冻电镜".into(), "cryo-ET".into()],
        ..Default::default()
    };
    let prov = [FieldSource { field: "keywords".into(), source: "llm".into(), confidence: 0.6 }];
    let id = w.upsert_resolved(&meta, &prov).unwrap();
    let d = w.get(id).unwrap().unwrap();
    assert_eq!(d.meta.keywords, ["冷冻电镜", "cryo-ET"]);
    assert_eq!(d.provenance[0].source, "llm");
    // an update without keywords does not erase them
    let later = WorkMeta { doi: Some("10.1/ab".into()), year: Some(2020), ..Default::default() };
    w.upsert_resolved(&later, &[]).unwrap();
    assert_eq!(w.get(id).unwrap().unwrap().meta.keywords.len(), 2);
    assert_eq!(w.find_by_doi(" 10.1/AB ").unwrap(), Some(id));
    assert_eq!(w.find_by_doi("10.1/zz").unwrap(), None);
}

#[test]
fn a_second_copy_with_the_same_model_read_title_fills_only_what_was_missing() {
    let s = Store::open_in_memory().unwrap();
    let w = s.works();
    let src = |f: &str| FieldSource { field: f.into(), source: "llm".into(), confidence: 0.7 };
    // the anonymised copy: title and venue, no author, no year
    let anon = WorkMeta { title: Some("组织的冷冻电子断层成像 样品制备方法探究".into()), venue: Some("清华大学".into()), ..Default::default() };
    let id = w.upsert_resolved(&anon, &[src("title"), src("venue")]).unwrap();
    assert_eq!(w.find_model_work_by_title("组织的冷冻电子断层成像样品制备方法探究").unwrap(), Some(id), "whitespace ignored");
    assert_eq!(w.find_model_work_by_title("另一篇").unwrap(), None);
    // a work titled the same from a registry is not a model-read one
    let reg = WorkMeta { title: Some("Same".into()), doi: Some("10.1/x".into()), ..Default::default() };
    w.upsert_resolved(&reg, &[FieldSource { field: "title".into(), source: "crossref".into(), confidence: 1.0 }]).unwrap();
    assert_eq!(w.find_model_work_by_title("same").unwrap(), None);

    let named = WorkMeta {
        title: Some("组织的冷冻电子断层成像样品制备方法探究".into()),
        venue: Some("别的".into()),
        year: Some(2023),
        authors: vec![Author { family: Some("王思涵".into()), ..Default::default() }],
        ..Default::default()
    };
    w.fill_missing(id, &named, &[src("title"), src("venue"), src("year"), src("authors")]).unwrap();
    let d = w.get(id).unwrap().unwrap();
    assert_eq!(d.meta.year, Some(2023));
    assert_eq!(d.meta.venue.as_deref(), Some("清华大学"), "present fields are kept");
    assert_eq!(d.meta.title.as_deref(), Some("组织的冷冻电子断层成像 样品制备方法探究"));
    assert_eq!(d.meta.authors.len(), 1);
}

#[test]
fn release_model_works_only_takes_untouched_model_only_works() {
    let s = Store::open_in_memory().unwrap();
    let (pl, w) = (s.pipeline(), s.works());
    let accepted = |reason: &str| ExtractRecord {
        version: "x1".into(),
        outcome: ExtractOutcome::Accepted,
        reason: Some(reason.into()),
        doc_type: Some("thesis".into()),
        p_paper: None,
        answer_json: Some("{}".into()),
        verified: false,
    };
    let work = |title: &str| w.upsert_resolved(&WorkMeta { title: Some(title.into()), ..Default::default() }, &[]).unwrap();
    // model only: released
    unresolved_blob(&s, "m1", "good", Some(("paper", 0.9, "head")));
    let model = work("Model read");
    w.link_blob("m1", model, None).unwrap();
    pl.set_extraction("m1", &accepted("llm")).unwrap();
    // resolved by an identifier (extract columns NULL): kept
    unresolved_blob(&s, "d1", "good", Some(("paper", 0.9, "identifier")));
    let by_doi = w.upsert_resolved(&WorkMeta { title: Some("By DOI".into()), doi: Some("10.1/x".into()), ..Default::default() }, &[]).unwrap();
    w.link_blob("d1", by_doi, None).unwrap();
    // matched by title: kept
    unresolved_blob(&s, "t1", "good", Some(("paper", 0.9, "head")));
    let by_title = work("By title");
    w.link_blob("t1", by_title, None).unwrap();
    pl.set_extraction("t1", &accepted("openalex_title")).unwrap();
    // a model copy plus a DOI-resolved copy of the same work: kept
    unresolved_blob(&s, "m2", "good", Some(("paper", 0.9, "head")));
    w.link_blob("m2", by_doi, None).unwrap();
    pl.set_extraction("m2", &accepted("llm")).unwrap();

    assert!(pl.release_model_works("x1").unwrap().is_empty(), "same version: nothing to re-read");
    assert_eq!(pl.release_model_works("x2").unwrap(), [model]);
    assert!(w.get(model).unwrap().is_none());
    for id in [by_doi, by_title] {
        assert!(w.get(id).unwrap().is_some(), "work {id} kept");
    }
    let q: Vec<String> = pl.extract_queue("x2", None).unwrap().into_iter().map(|t| t.sha256).collect();
    assert_eq!(q, ["m1"], "the released file is read again");
}

#[test]
fn dismissing_a_work_and_releasing_a_wrong_title_match() {
    let s = Store::open_in_memory().unwrap();
    let (pl, w) = (s.pipeline(), s.works());
    let work = |title: &str| w.upsert_resolved(&WorkMeta { title: Some(title.into()), ..Default::default() }, &[]).unwrap();
    unresolved_blob(&s, "r1", "good", Some(("paper", 0.9, "head")));
    let report = work("中期考核报告");
    w.link_blob("r1", report, None).unwrap();
    assert!(pl.dismiss_work(report).unwrap());
    assert!(w.get(report).unwrap().is_none(), "the work leaves the library");
    let (_, rows) = pl.unresolved_in(0, 50, None).unwrap();
    assert!(rows.iter().all(|r| r.sha256 != "r1"), "and is not listed as unresolved");
    assert!(pl.extract_queue("x9", None).unwrap().iter().all(|t| t.sha256 != "r1"), "nor read again");
    assert!(!pl.dismiss_work(report).unwrap(), "unknown work");

    unresolved_blob(&s, "t1", "good", Some(("paper", 0.9, "head")));
    let wrong = work("Wrong title");
    w.link_blob("t1", wrong, None).unwrap();
    let rec = ExtractRecord {
        version: "x1".into(),
        outcome: ExtractOutcome::Accepted,
        reason: Some("openalex_title".into()),
        doc_type: Some("preprint".into()),
        p_paper: None,
        answer_json: Some("{}".into()),
        verified: false,
    };
    pl.set_extraction("t1", &rec).unwrap();
    assert!(pl.release_work(wrong).unwrap());
    assert!(w.get(wrong).unwrap().is_none());
    assert_eq!(pl.work_id_of("t1").unwrap(), None);
}

#[test]
fn ocr_queue_and_head_ocr_resets_what_the_old_text_decided() {
    let s = Store::open_in_memory().unwrap();
    unresolved_blob(&s, "a-scan", "empty", Some(("unsure", 0.4, "name")));
    unresolved_blob(&s, "b-banner", "poor", Some(("not_paper", 0.1, "head")));
    unresolved_blob(&s, "c-good", "good", Some(("paper", 0.9, "head")));
    unresolved_blob(&s, "d-flagged", "good", None);
    unresolved_blob(&s, "e-flagged-late", "good", None);
    unresolved_blob(&s, "f-linked", "poor", None);
    unresolved_blob(&s, "g-old-mixed", "good", None);
    s.with_conn(|c| {
        c.execute_batch(
            "UPDATE blobs SET ocr_pages_json='[]' WHERE sha256 IN ('a-scan','b-banner','c-good','f-linked');
             UPDATE blobs SET pdf_kind='Mixed' WHERE sha256 IN ('c-good','g-old-mixed');
             UPDATE blobs SET ocr_pages_json='[2,3]' WHERE sha256='d-flagged';
             UPDATE blobs SET ocr_pages_json='[5]' WHERE sha256='e-flagged-late';
             UPDATE blobs SET extract_version='x1', extract_outcome='not_paper', doc_type_source='llm' WHERE sha256='b-banner';
             INSERT INTO works(id, title, created_at, updated_at) VALUES (7, 'T', 0, 0);
             UPDATE works SET index_dirty=0;
             UPDATE blobs SET work_id=7, meta_state='resolved' WHERE sha256='f-linked';",
        )?;
        Ok(())
    })
    .unwrap();
    let pl = s.pipeline();
    let q: Vec<String> = pl.ocr_queue("v1").unwrap().into_iter().map(|t| t.sha256).collect();
    assert_eq!(q, ["a-scan", "b-banner", "d-flagged", "f-linked", "g-old-mixed"]);

    let text = |ids: bool| OcrRecord {
        version: "v1".into(),
        outcome: OcrOutcome::Text,
        detail: None,
        ms: 900,
        head: Some(OcrHead {
            text_quality: "good".into(),
            identifiers_json: r#"{"dois":["10.1/x"]}"#.into(),
            has_identifiers: ids,
        }),
    };
    pl.set_ocr("b-banner", &text(true)).unwrap();
    pl.set_ocr("f-linked", &text(true)).unwrap();
    pl.set_ocr(
        "a-scan",
        &OcrRecord { version: "v1".into(), outcome: OcrOutcome::NoText, detail: None, ms: 10, head: None },
    )
    .unwrap();
    pl.set_ocr("d-flagged", &text(false)).unwrap();
    pl.set_ocr(
        "g-old-mixed",
        &OcrRecord { version: "v1".into(), outcome: OcrOutcome::NoText, detail: None, ms: 10, head: None },
    )
    .unwrap();
    assert!(pl.ocr_queue("v1").unwrap().is_empty(), "same version: done");
    assert_eq!(pl.ocr_queue("v2").unwrap().len(), 3, "a new engine version reads the still-thin ones again");

    type Row = (Option<String>, String, Option<String>, Option<String>, Option<String>, Option<String>, Option<String>, Option<i64>);
    let row = |sha: &str| -> Row {
        s.with_conn(|c| {
            Ok(c.query_row(
                "SELECT text_quality, meta_state, meta_reason, classify_version, extract_outcome, doc_type, \
                 ocr_outcome, work_id FROM blobs WHERE sha256=?1",
                [sha],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?)),
            )?)
        })
        .unwrap()
    };
    // new text with an identifier: back to metadata lookup, verdicts cleared
    let b = row("b-banner");
    assert_eq!(
        (b.0.as_deref(), b.1.as_str(), b.3.as_deref(), b.4.as_deref(), b.5.as_deref()),
        (Some("good"), "pending", None, None, None)
    );
    assert_eq!(pl.resolve_queue().unwrap().iter().filter(|t| t.sha256 == "b-banner").count(), 1);
    // new text without an identifier: classify again
    let d = row("d-flagged");
    assert_eq!((d.1.as_str(), d.2.as_deref()), ("skipped", Some("no identifier")));
    assert!(pl.classify_queue("c1").unwrap().iter().any(|t| t.sha256 == "d-flagged"));
    // nothing read: verdicts kept
    let a = row("a-scan");
    assert_eq!((a.0.as_deref(), a.3.as_deref(), a.6.as_deref()), (Some("empty"), Some("c1"), Some("no_text")));
    // a blob with a work keeps it and its metadata; the work is re-indexed
    let f = row("f-linked");
    assert_eq!((f.1.as_str(), f.7), ("resolved", Some(7)));
    assert_eq!(pl.dirty_works().unwrap(), [7]);
}

#[test]
fn books_front_matter_kind_and_isbn_identity() {
    let s = Store::open_in_memory().unwrap();
    let pl = s.pipeline();
    unresolved_blob(&s, "book", "good", Some(("not_paper", 0.0, "head")));
    s.with_conn(|c| {
        c.execute("UPDATE blobs SET page_count = 400, doc_type = 'book_or_chapter', meta_state = 'skipped' WHERE sha256 = 'book'", [])?;
        Ok(())
    })
    .unwrap();
    unresolved_blob(&s, "short", "good", Some(("paper", 0.9, "head")));
    // only long documents get their front matter read
    let q: Vec<String> = pl.front_queue("f1", 30).unwrap().into_iter().map(|t| t.sha256).collect();
    assert_eq!(q, ["book"]);
    // an ISBN on the copyright page sends it back to the metadata queue
    pl.set_front("book", &FrontRecord { version: "f1".into(), outcome: "text".into(), identifiers_json: Some(r#"{"isbn":["9783031511714"]}"#.into()) }).unwrap();
    assert!(pl.front_queue("f1", 30).unwrap().is_empty());
    assert_eq!(pl.resolve_queue().unwrap().len(), 1);
    // (the lookup found nothing: unresolved again)
    pl.set_meta_outcome("book", MetaOutcome::Unresolved, Some("title mismatch"), None, false).unwrap();
    // the book question, and a scholarly book becomes an extraction candidate
    assert_eq!(pl.book_queue("b1").unwrap().len(), 1);
    assert!(!pl.extract_queue("x1", None).unwrap().iter().any(|t| t.sha256 == "book"));
    pl.set_book_kind("book", "scholarly", 0.8, "b1").unwrap();
    assert!(pl.book_queue("b1").unwrap().is_empty());
    let t = pl.extract_queue("x1", None).unwrap().into_iter().find(|t| t.sha256 == "book").unwrap();
    assert!(t.book);

    // whole books are one work per ISBN; a chapter carrying the book's ISBN is not merged
    let w = s.works();
    let book = |t: &str| WorkMeta { title: Some("Cryo-Electron Tomography".into()), work_type: Some(t.into()), isbns: vec!["9783031511714".into()], ..Default::default() };
    let a = w.upsert_resolved(&book("book"), &[]).unwrap();
    assert_eq!(w.upsert_resolved(&book("monograph"), &[]).unwrap(), a);
    assert_ne!(w.upsert_resolved(&book("book-chapter"), &[]).unwrap(), a);
    let d = w.get(a).unwrap().unwrap();
    assert_eq!(d.meta.isbns, ["9783031511714"]);
}

#[test]
fn translations_follow_the_file_in_page_order() {
    let s = Store::open_in_memory().unwrap();
    s.with_conn(|c| Ok(c.execute("INSERT INTO blobs (sha256, size) VALUES ('x', 1)", [])?)).unwrap();
    let t = s.translations();
    let low = t.add("x", 2, [0.1, 0.6, 0.9, 0.7], "b", "乙", Some("m")).unwrap();
    t.add("x", 2, [0.1, 0.2, 0.9, 0.3], "a", "甲", None).unwrap();
    t.add("x", 1, [0.0, 0.9, 1.0, 1.0], "c", "丙", None).unwrap();
    let all = t.for_blob("x").unwrap();
    assert_eq!(all.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(), ["丙", "甲", "乙"]);
    assert_eq!(all[2].region, [0.1, 0.6, 0.9, 0.7]);
    t.delete(low.id).unwrap();
    assert_eq!(t.for_blob("x").unwrap().len(), 2);
    s.with_conn(|c| Ok(c.execute("DELETE FROM blobs WHERE sha256 = 'x'", [])?)).unwrap();
    assert!(t.for_blob("x").unwrap().is_empty());
}

#[test]
fn custom_providers_roundtrip_and_survive_reopen() {
    let path = temp_db("custom-providers");
    let row = CustomProviderRow {
        id: "custom-0a1b2c3d".into(),
        name: "我的网关".into(),
        base_url: "https://gw.example.com/v1".into(),
        requires_key: true,
        image_input: "yes".into(),
        models: vec!["m-a".into(), "m-b".into()],
    };
    {
        let s = Store::open(&path).unwrap();
        assert!(s.custom_providers().list().unwrap().is_empty());
        s.custom_providers().insert(&row).unwrap();
        assert!(s.custom_providers().insert(&row).is_err(), "ids are unique");
        assert_eq!(s.custom_providers().get(&row.id).unwrap(), Some(row.clone()));
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.custom_providers().list().unwrap(), vec![row.clone()]);

    let edited = CustomProviderRow { name: "改名".into(), models: vec![], requires_key: false, image_input: "unknown".into(), ..row.clone() };
    s.custom_providers().update(&edited).unwrap();
    assert_eq!(s.custom_providers().get(&row.id).unwrap(), Some(edited));
    let ghost = CustomProviderRow { id: "custom-ffffffff".into(), ..row.clone() };
    assert!(s.custom_providers().update(&ghost).is_err());

    // the CHECK keeps junk out of image_input
    let bad = CustomProviderRow { id: "custom-bad00000".into(), image_input: "maybe".into(), ..row.clone() };
    assert!(s.custom_providers().insert(&bad).is_err());

    s.custom_providers().delete(&row.id).unwrap();
    s.custom_providers().delete(&row.id).unwrap();
    assert!(s.custom_providers().list().unwrap().is_empty());
}

#[test]
fn blob_records_for_figures() {
    let s = Store::open_in_memory().unwrap();
    let w = s.works();
    unresolved_blob(&s, "aa", "good", Some(("paper", 0.9, "head")));
    unresolved_blob(&s, "bb", "good", Some(("paper", 0.9, "head")));
    let work = w.upsert_resolved(&WorkMeta { title: Some("T".into()), ..Default::default() }, &[]).unwrap();
    w.link_blob("aa", work, None).unwrap();
    w.link_blob("bb", work, None).unwrap();
    let known = w.known_blob_shas().unwrap();
    assert!(known.contains("aa") && known.contains("bb") && !known.contains("cc"));
    let mut links = w.blob_work_links().unwrap();
    links.sort();
    assert_eq!(links, vec![("aa".to_string(), work, true), ("bb".to_string(), work, false)]);
}

#[test]
fn version_14_from_another_branch_still_gets_custom_providers() {
    // A database whose version 14 came from another branch's migration (no custom_providers).
    let path = temp_db("mig14other");
    {
        let c = rusqlite::Connection::open(&path).unwrap();
        for sql in &crate::migrations::MIGRATIONS[..13] {
            c.execute_batch(sql).unwrap();
        }
        c.execute_batch("ALTER TABLE works ADD COLUMN corresponding_authors_json TEXT; PRAGMA user_version = 14").unwrap();
    }
    let s = Store::open(&path).unwrap();
    assert_eq!(s.schema_version().unwrap(), LATEST_VERSION);
    let n: i64 = s
        .with_conn(|c| Ok(c.query_row("SELECT count(*) FROM custom_providers", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(n, 0);
}
