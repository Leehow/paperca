use paperca_index::{Index, IndexError, SearchQuery, WorkDoc};

fn doc(id: i64, title: &str, abs: &str, full: &str) -> WorkDoc {
    WorkDoc {
        work_id: id,
        title: title.into(),
        abstract_text: abs.into(),
        fulltext: full.into(),
        ..Default::default()
    }
}

fn ids(idx: &Index, q: &str) -> Vec<i64> {
    idx.search(&SearchQuery::new(q)).unwrap().hits.iter().map(|h| h.work_id).collect()
}

fn corpus() -> (tempfile::TempDir, Index) {
    let dir = tempfile::tempdir().unwrap();
    let idx = Index::open_or_create(dir.path()).unwrap();
    {
        let mut w = idx.writer().unwrap();
        let mut d1 = doc(
            1,
            "Subtomogram averaging of nuclear pore complexes by cryo-ET",
            "We average subtomograms to resolve the nuclear pore at high resolution.",
            "",
        );
        d1.authors = vec!["Jane Smith".into(), "Wei Zhang".into()];
        d1.year = Some(2021);
        d1.doi = Some("10.1000/XYZ.123".into());
        let mut d2 = doc(
            2,
            "冷冻电镜亚断层平均方法研究",
            "本文提出一种基于冷冻电子断层扫描的亚断层平均流程,用于核孔复合体结构解析。",
            "",
        );
        d2.year = Some(2019);
        let mut d3 = doc(3, "Unrelated chemistry paper", "Catalysis of ammonia.", "In the appendix we mention nuclear pore once and 冷冻电镜 too.");
        d3.year = Some(2023);
        let d4 = doc(4, "Pore", "Something else entirely about ribosomes.", "nuclear");
        for d in [&d1, &d2, &d3, &d4] {
            w.upsert(d).unwrap();
        }
        w.commit().unwrap();
    }
    (dir, idx)
}

#[test]
fn english_stemming_and_phrase() {
    let (_d, idx) = corpus();
    // "averaging" stems to the same root as "average"/"averaged".
    assert!(ids(&idx, "subtomogram averaging").contains(&1));
    assert!(ids(&idx, "averaged").contains(&1));
    assert_eq!(ids(&idx, "\"nuclear pore\"")[0], 1);
    // Phrase must not match d4 where the words are in different fields.
    assert!(!ids(&idx, "\"nuclear pore\"").contains(&4));
}

#[test]
fn chinese_queries() {
    let (_d, idx) = corpus();
    assert_eq!(ids(&idx, "冷冻电镜")[0], 2);
    assert!(ids(&idx, "冷冻电镜").contains(&3)); // fulltext hit
    assert_eq!(ids(&idx, "亚断层平均")[0], 2);
    // Same words embedded in a different sentence still match.
    assert!(ids(&idx, "核孔复合体").contains(&2));
    assert!(ids(&idx, "亚断层平均流程").contains(&2));
}

#[test]
fn mixed_queries() {
    let (_d, idx) = corpus();
    let r = ids(&idx, "cryo-ET 亚断层平均");
    assert!(r.contains(&1) && r.contains(&2), "{r:?}");
    assert_eq!(ids(&idx, "nuclear pore 核孔")[..2].len(), 2);
}

#[test]
fn title_beats_fulltext() {
    let (_d, idx) = corpus();
    let r = ids(&idx, "nuclear pore");
    assert_eq!(r[0], 1);
    let pos3 = r.iter().position(|&i| i == 3).unwrap();
    assert!(pos3 > 0);
    // Direct boost check: title-only hit outranks fulltext-only hit.
    let dir = tempfile::tempdir().unwrap();
    let idx = Index::open_or_create(dir.path()).unwrap();
    let mut w = idx.writer().unwrap();
    w.upsert(&doc(10, "ribosome", "", "filler text mentioning tomography")).unwrap();
    w.upsert(&doc(11, "tomography", "", "filler")).unwrap();
    w.commit().unwrap();
    drop(w);
    assert_eq!(ids(&idx, "tomography"), vec![11, 10]);
}

#[test]
fn doi_exact_ranks_first() {
    let (_d, idx) = corpus();
    for q in ["10.1000/xyz.123", "https://doi.org/10.1000/XYZ.123", "doi:10.1000/xyz.123"] {
        assert_eq!(ids(&idx, q), vec![1], "{q}");
    }
}

#[test]
fn exclusion() {
    let (_d, idx) = corpus();
    let r = ids(&idx, "nuclear -ribosomes");
    assert!(r.contains(&1) && !r.contains(&4));
}

#[test]
fn author_field_and_year_syntax() {
    let (_d, idx) = corpus();
    assert_eq!(ids(&idx, "author:smith"), vec![1]);
    assert_eq!(ids(&idx, "Wei Zhang")[0], 1);
    assert!(ids(&idx, "nuclear +year:2021").contains(&1));
    assert!(!ids(&idx, "nuclear +year:2021").contains(&3));
}

#[test]
fn year_filter() {
    let (_d, idx) = corpus();
    let mut q = SearchQuery::new("nuclear pore 冷冻电镜");
    q.year_from = Some(2020);
    let r = idx.search(&q).unwrap();
    let got: Vec<i64> = r.hits.iter().map(|h| h.work_id).collect();
    assert!(got.contains(&1) && got.contains(&3) && !got.contains(&2), "{got:?}");
    q.year_to = Some(2021);
    assert_eq!(idx.search(&q).unwrap().hits.iter().map(|h| h.work_id).collect::<Vec<_>>(), vec![1]);
    // Docs without a year are excluded when a filter is active.
}

#[test]
fn snippets_marked_and_escaped() {
    let dir = tempfile::tempdir().unwrap();
    let idx = Index::open_or_create(dir.path()).unwrap();
    let mut w = idx.writer().unwrap();
    w.upsert(&doc(1, "Tom & <b>Jerry</b> pore study", "A study of the nuclear pore <script>x</script> complex.", "")).unwrap();
    w.upsert(&doc(2, "冷冻电镜进展", "冷冻电镜是结构生物学的重要工具。", "")).unwrap();
    w.commit().unwrap();
    drop(w);
    let r = idx.search(&SearchQuery::new("pore")).unwrap();
    let h = &r.hits[0];
    let t = h.title_snippet.as_deref().unwrap();
    assert!(t.contains("<mark>pore</mark>"), "{t}");
    assert!(t.contains("&amp;") && t.contains("&lt;b&gt;") && !t.contains("<b>"), "{t}");
    let b = h.body_snippet.as_deref().unwrap();
    assert!(b.contains("<mark>pore</mark>") && !b.contains("<script>"), "{b}");
    let r = idx.search(&SearchQuery::new("冷冻电镜")).unwrap();
    assert!(r.hits[0].title_snippet.as_deref().unwrap().contains("<mark>冷冻电镜</mark>"));
}

#[test]
fn upsert_replaces_and_delete_removes() {
    let (_d, idx) = corpus();
    assert!(ids(&idx, "ammonia").contains(&3));
    let mut w = idx.writer().unwrap();
    w.upsert(&doc(3, "Now about ribosomes", "Translation.", "")).unwrap();
    w.commit().unwrap();
    assert!(!ids(&idx, "ammonia").contains(&3));
    assert!(ids(&idx, "translation").contains(&3));
    assert_eq!(idx.num_docs(), 4);
    w.delete(3).unwrap();
    w.commit().unwrap();
    assert!(ids(&idx, "translation").is_empty());
    // Upsert twice in one batch keeps a single copy.
    w.upsert(&doc(7, "dup", "", "")).unwrap();
    w.upsert(&doc(7, "dup again", "", "")).unwrap();
    w.commit().unwrap();
    assert_eq!(ids(&idx, "dup").len(), 1);
}

#[test]
fn lenient_parsing_never_errors() {
    let (_d, idx) = corpus();
    for q in [
        "\"unterminated", "((", "nuclear AND", "title:", "-", "+", "foo:bar baz", "year:abc",
        "[1 TO", "{{}}", "\\", "a OR OR b", "~~~", "🙂🙂", "title:\"", "^2", "  ", "*", "?",
    ] {
        idx.search(&SearchQuery::new(q)).unwrap_or_else(|e| panic!("{q:?}: {e}"));
    }
    assert!(ids(&idx, "nuclear AND").contains(&1));
}

#[test]
fn paging() {
    let (_d, idx) = corpus();
    let mut q = SearchQuery::new("nuclear");
    q.limit = 1;
    let a = idx.search(&q).unwrap();
    assert!(a.total >= 3 && a.hits.len() == 1);
    q.offset = 1;
    let b = idx.search(&q).unwrap();
    assert_ne!(a.hits[0].work_id, b.hits[0].work_id);
}

#[test]
fn persists_and_detects_version_mismatch() {
    let dir = tempfile::tempdir().unwrap();
    {
        let idx = Index::open_or_create(dir.path()).unwrap();
        let mut w = idx.writer().unwrap();
        w.upsert(&doc(1, "persisted", "", "")).unwrap();
        w.commit().unwrap();
    }
    let idx = Index::open_or_create(dir.path()).unwrap();
    assert_eq!(ids(&idx, "persisted"), vec![1]);
    drop(idx);
    std::fs::write(dir.path().join("paperca_index_version"), "0").unwrap();
    match Index::open_or_create(dir.path()) {
        Err(IndexError::NeedsRebuild { found: Some(0), .. }) => {}
        other => panic!("expected NeedsRebuild, got {:?}", other.map(|_| ())),
    }
    std::fs::remove_file(dir.path().join("paperca_index_version")).unwrap();
    assert!(matches!(Index::open_or_create(dir.path()), Err(IndexError::NeedsRebuild { found: None, .. })));
    let idx = Index::reset(dir.path()).unwrap();
    assert_eq!(idx.num_docs(), 0);
    Index::open_or_create(dir.path()).unwrap();
}

#[test]
fn last_word_matches_as_prefix_while_typing() {
    let dir = tempfile::tempdir().unwrap();
    let idx = Index::open_or_create(dir.path()).unwrap();
    {
        let mut w = idx.writer().unwrap();
        w.upsert(&doc(1, "The molecular architecture of cadherins in native epidermal desmosomes", "", "")).unwrap();
        w.upsert(&doc(2, "Ribosome assembly in situ", "", "")).unwrap();
        w.commit().unwrap();
    }
    assert_eq!(ids(&idx, "desmo"), vec![1]);
    assert_eq!(ids(&idx, "native desmo"), vec![1]);
    // A finished word (trailing space) is not expanded.
    assert!(ids(&idx, "desmo ").is_empty());
    // Two letters are too short to expand.
    assert!(ids(&idx, "de").is_empty());
}
