//! `paperca`: headless command line for debugging and testing (DESIGN §4).

use clap::{Parser, Subcommand};
use paperca_core::{Core, default_db_path};
use paperca_llm::ChatEvent;
use std::io::{IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::{Command, ExitCode};

#[derive(Parser)]
#[command(name = "paperca", version, about = "Paperca command line")]
struct Cli {
    /// Database path (default: ~/Library/Application Support/paperca/paperca.db)
    #[arg(long, global = true, value_name = "PATH")]
    db: Option<PathBuf>,
    /// App data directory: database, index and caches live here (overrides --db)
    #[arg(long, global = true, value_name = "DIR")]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List known providers
    Providers,
    /// Read an API key from stdin (never echoed) and save it to the .env key file
    SetKey { provider: String },
    /// List models offered by a provider
    Models { provider: String },
    /// Send a minimal request to check the key and model; recorded in llm_calls
    Test { provider: String, model: String },
    /// Stream a chat reply: text to stdout, reasoning to stderr (dimmed)
    Chat {
        provider: String,
        model: String,
        prompt: String,
    },
    /// Discover PDFs (Spotlight, walkdir fallback), record them and hash new/modified ones
    Scan {
        /// Scan root (repeatable); default: configured scan roots, else $HOME
        #[arg(long = "root", value_name = "DIR")]
        roots: Vec<PathBuf>,
        /// Discover and report only; do not write the database or hash anything
        #[arg(long)]
        dry_run: bool,
    },
    /// Run the whole pipeline: discover, hash, inspect, resolve metadata, classify, extract, index
    Index {
        /// Scan root (repeatable); default: configured scan roots, else $HOME
        #[arg(long = "root", value_name = "DIR")]
        roots: Vec<PathBuf>,
        /// First forget works read from the model alone by an older extractor (unless you
        /// tagged, noted, collected or edited them); their files go through every stage again
        #[arg(long)]
        reread_model_works: bool,
    },
    /// The knowledge graph (stage `graph`): edges, paper cards, concepts, topics
    Graph,
    /// Discipline and sub-field of each work (stage `fields`, the bulk model)
    #[command(name = "classify-fields")]
    ClassifyFields,
    /// The library's tools as an MCP server on stdio (for Codex, Grok Build, …)
    Mcp,
    /// Forget works that came out wrong (read from the model or a title search) and read their files again
    Reread {
        work_ids: Vec<i64>,
    },
    /// Put the library skill and MCP server into your own Codex or Grok (or take them out)
    Integrate {
        /// codex or grok
        backend: String,
        #[arg(long)]
        remove: bool,
    },
    /// Semantic vectors (stage `embed`, Google key): work and page embeddings
    Embed {
        /// At most N works
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
    },
    /// Read metadata of unresolved papers with the bulk LLM (pipeline stage `extract`)
    Extract {
        /// Read at most N candidates (likeliest papers first)
        #[arg(long, value_name = "N")]
        limit: Option<usize>,
        /// Ask the model and the title search, print what would be created, write nothing
        #[arg(long)]
        dry_run: bool,
        /// First forget works read from the model alone by an older extractor (unless you
        /// tagged, noted, collected or edited them) and read their files again
        #[arg(long)]
        reread_model_works: bool,
    },
    /// Count the unresolved PDFs per group and decision source; print a few sample file names
    Unresolved {
        /// Number of sample rows (file names only, spread over the list)
        #[arg(long, default_value_t = 15)]
        sample: usize,
    },
    /// List the iCloud placeholders with their verdicts (judges and looks up records as needed)
    Icloud {
        /// Number of sample rows (file names only, spread over the list)
        #[arg(long, default_value_t = 15)]
        sample: usize,
    },
    /// Search the library and print the top hits
    Search {
        text: String,
        /// Number of hits
        #[arg(long, short = 'n', default_value_t = 10)]
        limit: i64,
    },
    /// Find papers that fit a sentence ("the secondary-electron paper by Xueming Li"): the bulk
    /// model plans keyword queries, then picks among the hits
    Find {
        /// The sentence; with --image, ignored (pass "")
        text: String,
        /// Find papers with a page like this PNG/JPEG instead
        #[arg(long, value_name = "FILE")]
        image: Option<PathBuf>,
        /// Number of papers
        #[arg(long, short = 'n', default_value_t = 10)]
        limit: usize,
    },
    /// What the Downloads organizer would do with ~/Downloads (moves nothing); --undo ID puts
    /// an organized file back
    Organize {
        #[arg(long, value_name = "MOVE_ID")]
        undo: Option<i64>,
    },
    /// The app's periodic check, once: scan ~/Downloads, run the stages, organize (auto mode)
    CheckDownloads,
    /// Papers most like this one (semantic vectors)
    Similar {
        work_id: i64,
        #[arg(long, short = 'n', default_value_t = 8)]
        limit: usize,
    },
    /// Show one work: metadata, files and field provenance
    Show { work_id: i64 },
    /// Ask the assistant (agent role model, library tools); answer to stdout, steps to stderr
    Agent {
        question: String,
        /// Pretend this paper is open on screen (the UI context), at --page
        #[arg(long, value_name = "WORK_ID")]
        paper: Option<i64>,
        #[arg(long, default_value_t = 1)]
        page: u32,
        /// Let an external agent answer: codex or grok (read-only, the library as its MCP server)
        #[arg(long)]
        backend: Option<String>,
    },
    /// Show settings
    Config {
        #[command(subcommand)]
        action: ConfigCmd,
    },
}

#[derive(Subcommand)]
enum ConfigCmd {
    /// Print the current configuration (never prints keys)
    Show,
    /// Downloads organizer: mode (confirm | auto | off) and how often to look, in minutes
    Organize {
        #[arg(long)]
        mode: String,
        #[arg(long, value_name = "MINUTES", default_value_t = 60)]
        every: u32,
    },
}

type Res = Result<(), Box<dyn std::error::Error>>;

/// Read one line from stdin, turning terminal echo off when interactive.
fn read_secret_line() -> std::io::Result<String> {
    let tty = std::io::stdin().is_terminal();
    if tty {
        eprint!("API key: ");
        let _ = std::io::stderr().flush();
        let _ = Command::new("stty").arg("-echo").status();
    }
    let mut buf = String::new();
    let res = if tty {
        std::io::stdin().read_line(&mut buf).map(|_| ())
    } else {
        std::io::stdin().read_to_string(&mut buf).map(|_| ())
    };
    if tty {
        let _ = Command::new("stty").arg("echo").status();
        eprintln!();
    }
    res?;
    Ok(buf.lines().next().unwrap_or("").trim().to_string())
}

fn gb(b: i64) -> f64 {
    b as f64 / 1e9
}

fn short(p: &str) -> String {
    match std::env::var("HOME") {
        Ok(h) if p.starts_with(&h) => format!("~{}", &p[h.len()..]),
        _ => p.to_string(),
    }
}

fn scan(core: &Core, db: &std::path::Path, roots: Vec<PathBuf>, dry_run: bool) -> Res {
    use paperca_scan::{ExcludeRules, discover_with_stats, hash_many, DEFAULT_HASH_THREADS};
    use paperca_store::{Change, FileRole, FoundFileRow};
    let store = core.store();
    let roots = if roots.is_empty() { store.library().scan_roots()? } else { roots };
    let roots = if roots.is_empty() { vec![paperca_core::home_dir()] } else { roots };
    let mut rules = ExcludeRules::default();
    if let Some(dir) = db.parent() {
        rules.exclude_app_data_dir(dir);
    }
    let t0 = std::time::Instant::now();
    let d = discover_with_stats(&roots, &rules)?;
    let dataless = d.files.iter().filter(|f| f.dataless).count();
    println!("roots: {}", roots.iter().map(|r| short(&r.to_string_lossy())).collect::<Vec<_>>().join(", "));
    println!("found: {} PDFs in {:.1}s ({} roots via walkdir fallback)", d.files.len(), t0.elapsed().as_secs_f64(), d.walked_roots);
    println!("excluded by rule: {} spotlight hits, {} directories pruned", d.excluded_files, d.pruned_dirs);
    println!("dataless (iCloud placeholders, not read): {dataless}");
    if dry_run {
        let mut new = 0;
        for f in &d.files {
            if store.files().by_path(&f.path.to_string_lossy())?.is_none() {
                new += 1;
            }
        }
        println!("dry run: {new} not yet in the database; nothing written");
        return Ok(());
    }
    let (mut new, mut unchanged, mut modified) = (0, 0, 0);
    let mut seen = Vec::with_capacity(d.files.len());
    for f in &d.files {
        let row = FoundFileRow {
            path: f.path.to_string_lossy().into_owned(),
            size: f.size as i64,
            mtime_ms: f.mtime_ms,
            dev: f.dev as i64,
            inode: f.inode as i64,
            dataless: f.dataless,
            where_from: f.where_from.clone(),
            role: FileRole::Linked,
        };
        let (id, ch) = store.files().upsert_found(&row)?;
        seen.push(id);
        match ch {
            Change::New => new += 1,
            Change::Unchanged => unchanged += 1,
            Change::Modified => modified += 1,
        }
    }
    let root_strs: Vec<String> = roots.iter().map(|r| r.to_string_lossy().into_owned()).collect();
    let missing = store.files().mark_missing_except(&seen, &root_strs)?;
    println!("new: {new}, unchanged: {unchanged}, modified: {modified}, newly missing: {missing}");

    let todo = store.files().needing_hash()?;
    let bytes: i64 = todo.iter().map(|f| f.size).sum();
    eprintln!("hashing {} files ({:.2} GB) with {} threads...", todo.len(), gb(bytes), DEFAULT_HASH_THREADS);
    let t1 = std::time::Instant::now();
    let paths: Vec<PathBuf> = todo.iter().map(|f| PathBuf::from(&f.path)).collect();
    let results = hash_many(&paths, DEFAULT_HASH_THREADS);
    let mut failed = 0;
    for (rec, res) in todo.iter().zip(results) {
        match res {
            Ok(sha) => store.files().set_hash(rec.id, &sha)?,
            Err(e) => {
                failed += 1;
                eprintln!("hash failed: {e:#}");
            }
        }
    }
    println!("hashed: {} ok, {failed} failed in {:.1}s", todo.len() - failed, t1.elapsed().as_secs_f64());

    let groups = store.blobs().duplicate_groups()?;
    let wasted: i64 = groups.iter().map(|g| g.wasted_bytes()).sum();
    println!("duplicate groups: {}, wasted: {:.2} GB", groups.len(), gb(wasted));
    for g in groups.iter().take(5) {
        println!("  {:.1} MB wasted, {} copies of {:.1} MB", g.wasted_bytes() as f64 / 1e6, g.paths.len(), g.size as f64 / 1e6);
        for p in &g.paths {
            println!("    {}", short(p));
        }
    }
    println!("total wall time: {:.1}s", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Terminal progress line on stderr (rewritten in place when interactive).
fn progress_printer() -> impl Fn(paperca_core::Progress) + Send + Sync + 'static {
    let tty = std::io::stderr().is_terminal();
    let last = std::sync::Mutex::new(String::new());
    move |p: paperca_core::Progress| {
        let line = match &p.message {
            Some(m) => format!("{:<9} {}/{}  {m}", p.stage.as_str(), p.done, p.total),
            None => format!("{:<9} {}/{}", p.stage.as_str(), p.done, p.total),
        };
        let Ok(mut l) = last.lock() else { return };
        if tty {
            eprint!("\r\x1b[2K{line}");
            if p.done >= p.total {
                eprintln!();
            }
        } else if p.done >= p.total || p.done == 0 {
            eprintln!("{line}");
        }
        *l = line;
    }
}

async fn index(core: &Core, roots: Vec<PathBuf>, reread_model_works: bool) -> Res {
    let lib = core.library();
    let opts = paperca_core::RunOptions { scan_roots: roots, reread_model_works, ..Default::default() };
    let r = lib.run_pipeline(opts, progress_printer(), || {}).await?;
    if r.released > 0 {
        println!("{} model-only works forgotten to be read again", r.released);
    }
    println!("roots: {}", r.roots.iter().map(|p| short(p)).collect::<Vec<_>>().join(", "));
    println!(
        "discover: {} PDFs ({} excluded by rule, {} dataless); {} new, {} modified, {} newly missing",
        r.pdfs_found, r.excluded_by_rule, r.dataless, r.new_files, r.modified_files, r.newly_missing
    );
    println!("hash: {} ok, {} failed", r.hashed, r.hash_failed);
    println!(
        "inspect: {} ok, {} unreadable, {} skipped; {} with identifiers",
        r.inspected, r.inspect_failed, r.inspect_skipped, r.with_identifiers
    );
    println!("ocr: {} got text, {} read nothing, {} failed", r.ocr_text, r.ocr_no_text, r.ocr_failed);
    println!("front matter: {} read ({} with new identifiers), {} failed", r.front_read, r.front_new_ids, r.front_failed);
    println!(
        "metadata: {} resolved, {} unresolved, {} lookup failures (retried next run); {} API requests",
        r.resolved, r.unresolved, r.lookup_failed, r.api_requests
    );
    println!(
        "classify: {} judged, {} failed (retried next run); books: {} judged, {} scholarly",
        r.classified, r.classify_failed, r.books_judged, r.books_scholarly
    );
    println!(
        "extract: {} works ({} matched by title), {} rejected, {} not papers, {} failed (retried next run)",
        r.extracted, r.extract_by_title, r.extract_rejected, r.extract_not_paper, r.extract_failed
    );
    println!(
        "index: {} works written ({} full texts, {} extraction failures){}",
        r.indexed,
        r.text_extracted,
        r.text_failed,
        if r.index_rebuilt { ", index rebuilt" } else { "" }
    );
    for (stage, secs) in &r.stage_secs {
        println!("  {stage:<9} {secs:>8.1}s");
    }
    println!("total: {:.1}s{}", r.total_secs, if r.cancelled { " (cancelled)" } else { "" });
    let s = lib.stats()?;
    println!(
        "library: {} papers, {} unresolved, {} PDFs seen, {} duplicate groups ({:.1} MB wasted)",
        s.papers, s.unresolved, s.pdfs_seen, s.duplicate_groups, s.wasted_bytes as f64 / 1e6
    );
    for (reason, n) in core.store().pipeline().unresolved_by_reason()? {
        println!("  unresolved / {reason}: {n}");
    }
    Ok(())
}

fn organize(core: &Core) -> Res {
    let plan = core.library().organize_plan()?;
    println!("{}: library {}", short(&plan.folder), plan.library_root.as_deref().unwrap_or("(none chosen)"));
    for i in &plan.items {
        match i.action {
            paperca_core::OrganizeAction::Move => println!(
                "move   {}\n    -> {}{}",
                i.file_name,
                i.to_path.as_deref().map(short).unwrap_or_else(|| "?".into()),
                if i.verified { "" } else { "  (record not checked against the PDF)" }
            ),
            paperca_core::OrganizeAction::Trash => println!(
                "trash? {}\n    already in the library as {}",
                i.file_name,
                i.library_copy.as_deref().map(short).unwrap_or_default()
            ),
        }
    }
    for f in &plan.folders {
        let what = match f.choice {
            None => "not decided: its papers wait",
            Some(paperca_core::FolderChoice::Each) => "organized one by one",
            Some(paperca_core::FolderChoice::Ignore) => "left alone",
        };
        println!("folder {}: {} papers to file of {} PDFs ({what})", f.name, f.papers, f.pdfs);
    }
    let moves = plan.items.iter().filter(|i| i.action == paperca_core::OrganizeAction::Move).count();
    println!(
        "{moves} to move, {} already in the library, {} not recognised (left alone), {} settling",
        plan.items.len() - moves,
        plan.unrecognized,
        plan.settling
    );
    Ok(())
}

async fn find(core: &Core, text: &str, limit: usize) -> Res {
    let t = std::time::Instant::now();
    let r = core.find_papers(text, limit).await?;
    eprintln!("queries: {}", r.queries.join(" | "));
    eprintln!("{} candidates read, {:.1}s", r.candidates, t.elapsed().as_secs_f64());
    if r.items.is_empty() {
        println!("nothing in the library fits");
    }
    for p in &r.items {
        let w = &p.work;
        let year = w.year.map(|y| y.to_string()).unwrap_or_else(|| "-".into());
        println!("[{}] {} ({year}, {})\n    {}", w.id, w.title, w.first_author.as_deref().unwrap_or("-"), p.why);
    }
    Ok(())
}

async fn extract(core: &Core, limit: Option<usize>, dry_run: bool, reread_model_works: bool) -> Res {
    let lib = core.library();
    let opts = paperca_core::ExtractOptions { limit, dry_run, reread_model_works, ..Default::default() };
    let r = lib.run_extract(opts, progress_printer()).await?;
    let Some(version) = &r.version else {
        println!("no usable bulk model (choose one for the bulk role and save its key); nothing done");
        return Ok(());
    };
    println!("extractor {version}{}", if r.dry_run { " (dry run: nothing written)" } else { "" });
    if r.released > 0 {
        println!("{} model-only works forgotten to be read again", r.released);
    }
    for it in &r.items {
        println!("{}  {}", it.outcome, short(&it.path));
        match it.outcome.as_str() {
            "accepted" => {
                let authors = match it.authors.len() {
                    0 => "-".to_string(),
                    1..=3 => it.authors.join("; "),
                    n => format!("{}; ... ({n} authors)", it.authors[..3].join("; ")),
                };
                println!("    title:   {}", it.title.as_deref().unwrap_or("-"));
                println!("    authors: {authors}");
                println!(
                    "    year {} | venue {} | doi {} | abstract {} | {} | via {} | verified {}",
                    it.year.map_or("-".to_string(), |y| y.to_string()),
                    it.venue.as_deref().unwrap_or("-"),
                    it.doi.as_deref().unwrap_or("-"),
                    if it.has_abstract { "yes" } else { "no" },
                    it.doc_type.as_deref().unwrap_or("-"),
                    it.via.as_deref().unwrap_or("-"),
                    it.verified
                );
            }
            "not_paper" => println!("    {} ({})", it.doc_type.as_deref().unwrap_or("-"), it.title.as_deref().unwrap_or("no title")),
            _ => {}
        }
        if let Some(reason) = &it.reason {
            println!("    {reason}");
        }
    }
    println!(
        "{} candidates: {} {} ({} matched by title), {} rejected, {} not papers, {} failed{}",
        r.candidates,
        r.accepted,
        if r.dry_run { "would become works" } else { "works created" },
        r.by_title,
        r.rejected,
        r.not_paper,
        r.failed,
        if r.cancelled { " (cancelled)" } else { "" }
    );
    Ok(())
}

/// `n` evenly spread elements of `items`.
fn spread<T>(items: &[T], n: usize) -> Vec<&T> {
    if items.is_empty() || n == 0 {
        return vec![];
    }
    let step = (items.len() as f64 / n as f64).max(1.0);
    (0..n.min(items.len())).map(|i| &items[((i as f64 * step) as usize).min(items.len() - 1)]).collect()
}

fn file_name(p: &str) -> &str {
    p.rsplit(std::path::is_separator).next().unwrap_or(p)
}

fn unresolved(core: &Core, sample: usize) -> Res {
    println!("unresolved PDFs by group / decided by:");
    let mut total = 0;
    for (group, by, n) in core.store().pipeline().unresolved_by_group()? {
        println!("  {group:<10} {by:<10} {n}");
        total += n;
    }
    println!("  total {total}");
    let all = core.library().list_unresolved(0, 100_000, None)?.items;
    println!("sample (file names only):");
    for u in spread(&all, sample) {
        println!(
            "  {:<10} {:<10} p={:<5} {}",
            u.label.as_deref().unwrap_or("-"),
            u.decided_by.as_deref().unwrap_or("-"),
            u.p_paper.map_or("-".to_string(), |p| format!("{p:.2}")),
            file_name(&u.path)
        );
    }
    Ok(())
}

async fn icloud(core: &Core, sample: usize) -> Res {
    let t0 = std::time::Instant::now();
    let l = core.library().list_icloud().await?;
    let secs = t0.elapsed().as_secs_f64();
    println!("{} placeholders, {:.2} GB, listed in {secs:.1}s", l.items.len(), gb(l.total_bytes));
    let mut counts: std::collections::BTreeMap<(String, String, bool), usize> = Default::default();
    let mut resolved = 0;
    let mut ident = 0;
    for it in &l.items {
        let (label, by, supp) = match &it.verdict {
            Some(v) => (v.label.clone(), v.decided_by.clone().unwrap_or_else(|| "-".into()), v.supplementary),
            None => ("(none)".into(), "-".into(), false),
        };
        if by == "identifier" {
            ident += 1;
        }
        resolved += it.resolved.is_some() as usize;
        *counts.entry((label, by, supp)).or_default() += 1;
    }
    for ((label, by, supp), n) in &counts {
        println!("  {label:<10} {by:<11} {}{n}", if *supp { "supplement " } else { "" });
    }
    println!("with an identifier: {ident}; record found before download: {resolved}");
    println!("sample (file names only):");
    for it in spread(&l.items, sample) {
        let (label, by, p) = match &it.verdict {
            Some(v) => (v.label.as_str(), v.decided_by.as_deref().unwrap_or("-"), v.p_paper),
            None => ("(none)", "-", 0.0),
        };
        println!(
            "  {label:<10} {by:<10} p={p:<5.2} {}{}",
            file_name(&it.path),
            it.resolved.as_ref().map(|r| format!("  => {}", r.title)).unwrap_or_default()
        );
    }
    Ok(())
}

fn search(core: &Core, text: &str, limit: i64) -> Res {
    let page = core.library().search(text, None, None, 0, limit)?;
    println!("{} hits", page.total);
    for (i, h) in page.items.iter().enumerate() {
        let w = &h.work;
        println!(
            "{:>2}. [{}] {}  ({}, {})  score {:.2}",
            i + 1,
            w.id,
            w.title,
            w.first_author.as_deref().unwrap_or("?"),
            w.year.map(|y| y.to_string()).unwrap_or_else(|| "n.d.".into()),
            h.score
        );
    }
    Ok(())
}

fn show(core: &Core, id: i64) -> Res {
    let d = core.library().get_work(id)?;
    let s = &d.summary;
    println!("#{}  {}", s.id, s.title);
    let authors: Vec<&str> = d.authors.iter().map(|a| a.display.as_str()).collect();
    println!("authors:  {}", authors.join("; "));
    println!(
        "venue:    {}  year {:?}  vol {:?} issue {:?} pages {:?}",
        s.venue.as_deref().unwrap_or("-"), s.year, d.volume, d.issue, d.pages
    );
    println!(
        "ids:      doi={:?} arxiv={:?} pmid={:?} pmcid={:?}",
        s.doi, d.arxiv_id, d.pmid, d.pmcid
    );
    println!("verified: {}  cited_by: {:?}  oa: {:?}", d.verified, d.cited_by_count, d.oa_url);
    if let Some(p) = &d.published_version_doi {
        println!("published version: {p}");
    }
    if let Some(a) = &d.abstract_text {
        println!("abstract: {}", a.chars().take(400).collect::<String>());
    }
    for f in &d.files {
        println!("file:     {} {} ({} bytes)", if f.present { "+" } else { "-" }, short(&f.path), f.size);
    }
    for p in &d.provenance {
        println!("  {:<18} {:<9} {:?}", p.field, p.source, p.confidence);
    }
    Ok(())
}

async fn run(cli: Cli) -> Res {
    let db = match (&cli.data_dir, cli.db) {
        (Some(d), _) => d.join("paperca.db"),
        (None, Some(db)) => db,
        (None, None) => default_db_path(),
    };
    let core = Core::open(&db)?;
    match cli.command {
        Cmd::Providers => {
            for p in core.providers() {
                let key = if !p.requires_key {
                    "no key needed"
                } else if core.has_key(&p.id)? {
                    "key saved"
                } else {
                    "no key"
                };
                println!("{:<14} {:<34} {}", p.id, p.name, key);
            }
        }
        Cmd::SetKey { provider } => {
            let key = read_secret_line()?;
            let exists = core.save_key(&provider, &key)?;
            println!("{provider}: key {}", if exists { "saved" } else { "not found after save" });
        }
        Cmd::Models { provider } => {
            for m in core.list_models(&provider).await? {
                match m.context_window {
                    Some(c) => println!("{}\t{}", m.id, c),
                    None => println!("{}", m.id),
                }
            }
        }
        Cmd::Test { provider, model } => {
            let r = core.test_connection(&provider, &model, None).await?;
            if r.ok {
                println!("ok  {} ms", r.latency_ms);
            } else {
                println!("FAILED after {} ms: {}", r.latency_ms, r.error.unwrap_or_default());
                return Err("test failed".into());
            }
        }
        Cmd::Chat { provider, model, prompt } => {
            let mut out = std::io::stdout();
            let mut err = std::io::stderr();
            let mut reasoning_open = false;
            core.chat(&provider, &model, None, "cli_chat", &prompt, |ev| match ev {
                ChatEvent::ReasoningDelta(t) => {
                    if !reasoning_open {
                        let _ = write!(err, "\x1b[2m");
                        reasoning_open = true;
                    }
                    let _ = write!(err, "{t}");
                    let _ = err.flush();
                }
                ChatEvent::TextDelta(t) => {
                    if reasoning_open {
                        let _ = writeln!(err, "\x1b[0m");
                        reasoning_open = false;
                    }
                    let _ = write!(out, "{t}");
                    let _ = out.flush();
                }
                _ => {}
            })
            .await?;
            if reasoning_open {
                let _ = writeln!(err, "\x1b[0m");
            }
            println!();
        }
        Cmd::Scan { roots, dry_run } => scan(&core, &db, roots, dry_run)?,
        Cmd::Index { roots, reread_model_works } => {
            paperca_core::install_local_judge(core.library());
            index(&core, roots, reread_model_works).await?
        }
        Cmd::Extract { limit, dry_run, reread_model_works } => extract(&core, limit, dry_run, reread_model_works).await?,
        Cmd::Unresolved { sample } => unresolved(&core, sample)?,
        Cmd::Icloud { sample } => {
            paperca_core::install_local_judge(core.library());
            icloud(&core, sample).await?
        }
        Cmd::Search { text, limit } => search(&core, &text, limit)?,
        Cmd::Find { image: Some(path), limit, .. } => {
            let t = std::time::Instant::now();
            let found = core.find_by_image(std::fs::read(&path)?, limit).await?;
            eprintln!("{:.1}s", t.elapsed().as_secs_f64());
            for p in found {
                println!("[{}] {}{}", p.work.id, p.work.title, p.page.map(|n| format!("  (p.{n})")).unwrap_or_default());
            }
        }
        Cmd::Find { text, limit, image: None } => find(&core, &text, limit).await?,
        Cmd::Similar { work_id, limit } => {
            for p in core.similar_works(work_id, limit)? {
                println!("[{}] {} ({})", p.work.id, p.work.title, p.work.year.map(|y| y.to_string()).unwrap_or_else(|| "-".into()));
            }
        }
        Cmd::Mcp => {
            let data_dir = core.library().data_dir().to_path_buf();
            let on_open: paperca_agent::mcp::OnOpen =
                std::sync::Arc::new(move |paper, page| paperca_core::bridge::send_open(&data_dir, paper, page));
            let relay = paperca_agent::mcp::app_relay(core.library().data_dir().to_path_buf());
            paperca_agent::mcp::serve_stdio(std::sync::Arc::new(core.library().clone()), on_open, Some(relay)).await?;
        }
        Cmd::Reread { work_ids } => {
            let mut shas = Vec::new();
            for id in work_ids {
                let blobs: Vec<String> = core.store().works().get(id)?.map(|d| d.blobs.into_iter().map(|b| b.sha256).collect()).unwrap_or_default();
                let ok = core.library().release_work(id)?;
                println!("work {id}: {}", if ok { "released" } else { "kept (touched by you, or resolved by an identifier)" });
                if ok {
                    shas.extend(blobs);
                }
            }
            // Each file goes through the lookups and the reading again, nothing else is scanned.
            for sha in shas {
                core.library()
                    .run_pipeline(paperca_core::RunOptions { only_sha: Some(sha.clone()), ..Default::default() }, |_| {}, || {})
                    .await?;
                let now = core.store().pipeline().work_id_of(&sha)?;
                let title = match now {
                    Some(w) => core.library().get_work(w)?.summary.title,
                    None => "(no work yet)".into(),
                };
                println!("{}: {title}", &sha[..12]);
            }
        }
        Cmd::Integrate { backend, remove } => {
            use paperca_agent::external::{Backend, ExternalConfig, install_globally, installed_globally, uninstall_globally};
            let b = Backend::parse(&backend).ok_or("codex or grok")?;
            if remove {
                uninstall_globally(b).await?;
            } else {
                let cfg = ExternalConfig {
                    workspace: core.library().data_dir().join("assistant"),
                    data_dir: core.library().data_dir().to_path_buf(),
                    mcp_program: std::env::current_exe()?,
                    mcp_args: vec!["mcp".into()],
                };
                install_globally(&cfg, b).await?;
            }
            println!("{backend}: {}", if installed_globally(b) { "installed" } else { "not installed" });
        }
        Cmd::Graph => {
            let t = std::time::Instant::now();
            let r = core.library().run_graph(progress_printer()).await?;
            println!(
                "graph: {} cites, {} similar edges; {} new paper cards; {} concepts merged; {} topics; {:.1}s",
                r.graph_cites, r.graph_similar, r.cards, r.concepts_merged, r.topics, t.elapsed().as_secs_f64()
            );
            for tp in core.store().graph().topics()? {
                println!("  {:>3}  {}  {}", tp.size, tp.name, tp.description.unwrap_or_default());
            }
        }
        Cmd::ClassifyFields => {
            let t = std::time::Instant::now();
            let r = core.library().run_fields(progress_printer()).await?;
            println!("fields: {} works classified in {:.1}s", r.fields_labeled, t.elapsed().as_secs_f64());
            for row in core.store().fields().subfields()? {
                println!("  {:>4}  {} / {}", row.works, row.discipline, row.subfield);
            }
        }
        Cmd::Embed { limit } => {
            let lib = core.library();
            let Some(v) = lib.embed_version() else {
                println!("no Google key saved (paperca set-key google): nothing to embed with");
                return Ok(());
            };
            let t = std::time::Instant::now();
            let r = lib.run_embed(limit, progress_printer()).await?;
            println!(
                "{v}: {} vectors stored, {} failed (retried next run), {} tokens, {:.1}s",
                r.embedded, r.embed_failed, r.embed_tokens, t.elapsed().as_secs_f64()
            );
            let (n, img) = core.store().embeddings().count(&v)?;
            println!("in the library: {n} vectors, {img} with a page picture");
        }
        Cmd::Organize { undo: Some(id) } => println!("back at {}", core.library().organize_undo(id)?),
        Cmd::Organize { undo: None } => organize(&core)?,
        Cmd::CheckDownloads => {
            paperca_core::install_local_judge(core.library());
            let t = std::time::Instant::now();
            match core.library().check_downloads(|| {}).await? {
                None => println!("skipped (organizer off, a scan running, or no ~/Downloads)"),
                Some(r) => {
                    println!(
                        "discover {} PDFs ({} new, {} modified); hashed {}; inspected {}; ocr {}+{}+{}; front {}; metadata {}+{}+{} ({} API requests); classify {}, books {}; extract {}+{}+{}+{}; indexed {}; organized {}",
                        r.pdfs_found, r.new_files, r.modified_files, r.hashed, r.inspected, r.ocr_text, r.ocr_no_text, r.ocr_failed,
                        r.front_read, r.resolved, r.unresolved, r.lookup_failed, r.api_requests, r.classified, r.books_judged,
                        r.extracted, r.extract_rejected, r.extract_not_paper, r.extract_failed, r.text_extracted, r.organized
                    );
                    for (stage, secs) in &r.stage_secs {
                        println!("  {stage:<9} {secs:6.2}s");
                    }
                }
            }
            println!("total {:.1}s", t.elapsed().as_secs_f64());
        }
        Cmd::Show { work_id } => show(&core, work_id)?,
        Cmd::Agent { question, paper, page, backend } => agent(core, &question, paper, page, backend.as_deref()).await?,
        Cmd::Config { action: ConfigCmd::Organize { mode, every } } => {
            let m = match mode.as_str() {
                "confirm" => paperca_store::InboxMode::Confirm,
                "auto" => paperca_store::InboxMode::Auto,
                "off" => paperca_store::InboxMode::Off,
                _ => return Err(format!("unknown mode {mode:?} (confirm | auto | off)").into()),
            };
            core.set_organize_settings(m, every)?;
            println!("downloads organizer: {m:?}, every {} min (the app picks it up at its next check)", every.clamp(5, 1440));
        }
        Cmd::Config { action: ConfigCmd::Show } => {
            let s = core.onboarding_state()?;
            println!("db: {}", db.display());
            println!("onboarding completed: {}", s.completed);
            for (role, choice) in &s.roles {
                match choice {
                    Some(c) => println!("role {role}: {} / {}", c.provider_id, c.model),
                    None => println!("role {role}: (unset)"),
                }
            }
            println!("library root: {}", s.library_root.as_deref().unwrap_or("(unset)"));
            println!("scan roots: {}", if s.scan_roots.is_empty() { "(unset)".to_string() } else { s.scan_roots.join(", ") });
            println!("inbox mode: {:?}, every {} min", s.inbox_mode, s.inbox_check_interval_minutes);
            println!("providers with saved key: {}", s.providers_with_saved_key.join(", "));
        }
    }
    Ok(())
}

/// One agent turn from the command line, printing the same events the UI receives.
async fn agent(core: Core, question: &str, paper: Option<i64>, page: u32, backend: Option<&str>) -> Res {
    use paperca_agent::{Agent, AgentContext, AgentEvent, CoreModel, Emit, OpenTab, PaperView, View};
    let core = std::sync::Arc::new(core);
    let mut ctx = AgentContext::default();
    if let Some(id) = paper {
        let title = core.library().get_work(id)?.summary.title;
        let page_count = core.library().page_texts(id).map(|p| p.len() as u32).unwrap_or(0);
        ctx.view = View::Paper;
        ctx.paper = Some(PaperView { paper_id: id, title: title.clone(), page, page_count });
        ctx.open_tabs = vec![OpenTab { paper_id: id, title }];
    }
    let backend = match backend {
        None => None,
        Some(b) => Some(paperca_agent::external::Backend::parse(b).ok_or("--backend: codex or grok")?),
    };
    let external = paperca_agent::external::ExternalConfig {
        workspace: core.library().data_dir().join("assistant"),
        data_dir: core.library().data_dir().to_path_buf(),
        mcp_program: std::env::current_exe()?,
        mcp_args: vec!["mcp".into()],
    };
    let agent = Agent::new(
        std::sync::Arc::new(CoreModel(core.clone())),
        std::sync::Arc::new(core.library().clone()),
    )
    .with_external(external);
    let emit: Emit = std::sync::Arc::new(|ev| {
        let mut err = std::io::stderr();
        match ev {
            AgentEvent::Text { text } => {
                print!("{text}");
                let _ = std::io::stdout().flush();
            }
            AgentEvent::Reasoning { text } => {
                let _ = write!(err, "\x1b[2m{text}\x1b[0m");
            }
            AgentEvent::Step { n } => {
                let _ = writeln!(err, "\n\x1b[36m── step {n}\x1b[0m");
            }
            AgentEvent::ToolStart { name, args, .. } => {
                let _ = writeln!(err, "\n\x1b[33m→ {name} {args}\x1b[0m");
            }
            AgentEvent::ToolEnd { ok, summary, .. } => {
                let _ = writeln!(err, "\x1b[33m  {} {summary}\x1b[0m", if ok { "✓" } else { "✗" });
            }
            AgentEvent::OpenPaper { paper_id, page } => {
                let _ = writeln!(err, "  (open paper {paper_id} page {page:?})");
            }
            AgentEvent::Done { steps, tokens_in, tokens_out, cancelled } => {
                println!();
                let _ = writeln!(err, "── done: {steps} steps, {tokens_in} in / {tokens_out} out, cancelled={cancelled}");
            }
            AgentEvent::Error { message } => {
                let _ = writeln!(err, "\nerror: {message}");
            }
        }
    });
    agent.send_with(None, backend, question, &[], &ctx, emit).await?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    let res = run(Cli::parse()).await;
    // The llama-server sidecar must not outlive the command.
    paperca_core::shutdown_local_judge();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
