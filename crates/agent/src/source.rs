//! What the tools read: the library's search, listing, detail and per-page text.

use paperca_core::{Library, Page, SearchHit, WorkDetail, WorkSort, WorkSummary};

/// Long side, in pixels, of a page picture for the model: figure detail stays readable.
pub const VIEW_PAGE_PX: u32 = 1600;
/// A page picture is drawn smaller again when its PNG is larger than this (photographic pages).
pub const VIEW_PAGE_MAX_BYTES: usize = 1_500_000;

/// Read-only access to the library. Methods may block (index search, PDF text extraction);
/// the tools call them on the blocking pool.
pub trait PaperSource: Send + Sync + 'static {
    fn search(&self, query: &str, year_from: Option<i32>, year_to: Option<i32>, limit: i64) -> Result<Page<SearchHit>, String>;
    fn list(&self, sort: WorkSort, offset: i64, limit: i64) -> Result<Page<WorkSummary>, String>;
    fn get(&self, paper_id: i64) -> Result<WorkDetail, String>;
    /// `(pdf page number, text)`, 1-based, in order. Blank text = no text layer on that page.
    fn pages(&self, paper_id: i64) -> Result<Vec<(u32, String)>, String>;
    /// Papers nearest to a sentence by meaning (semantic vectors), best first: `(paper, best
    /// page)`. Empty when the library has no vectors.
    fn semantic(&self, _query: &str, _limit: usize) -> Result<Vec<(WorkSummary, Option<i64>)>, String> {
        Ok(Vec::new())
    }
    /// Pictures of PDF pages as PNG, in the order asked: `(page, bytes)`. `sha` picks one of the
    /// paper's files (the primary one without it). Err with a reason when they cannot be drawn.
    fn page_images(&self, _paper_id: i64, _sha: Option<&str>, _pages: &[u32]) -> Result<Vec<(u32, Vec<u8>)>, String> {
        Err("这里不能把页面画成图片".into())
    }
    /// Search the scholarly literature online (not the library).
    fn search_online(&self, _q: &paperca_core::online::LitQuery) -> Result<paperca_core::online::OnlineResult, String> {
        Err("这里不能上网检索".into())
    }
    /// The page open in the app's browser: `(url, title, text by page)`; `None` without one.
    fn web_page(&self) -> Result<Option<(String, String, Vec<(u32, String)>)>, String> {
        Ok(None)
    }
}

impl PaperSource for Library {
    fn search(&self, query: &str, year_from: Option<i32>, year_to: Option<i32>, limit: i64) -> Result<Page<SearchHit>, String> {
        Library::search(self, query, year_from, year_to, 0, limit).map_err(|e| e.to_string())
    }
    fn list(&self, sort: WorkSort, offset: i64, limit: i64) -> Result<Page<WorkSummary>, String> {
        self.list_works(offset, limit, sort, false).map_err(|e| e.to_string())
    }
    fn get(&self, paper_id: i64) -> Result<WorkDetail, String> {
        self.get_work(paper_id).map_err(|e| e.to_string())
    }
    fn pages(&self, paper_id: i64) -> Result<Vec<(u32, String)>, String> {
        self.page_texts(paper_id).map_err(|e| e.to_string())
    }
    fn page_images(&self, paper_id: i64, sha: Option<&str>, pages: &[u32]) -> Result<Vec<(u32, Vec<u8>)>, String> {
        self.render_pages(paper_id, sha, pages, VIEW_PAGE_PX, VIEW_PAGE_MAX_BYTES).map_err(|e| e.to_string())
    }
    fn search_online(&self, q: &paperca_core::online::LitQuery) -> Result<paperca_core::online::OnlineResult, String> {
        // Tools run on the blocking pool, inside the runtime: wait for the async search here.
        let handle = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        handle.block_on(Library::search_online(self, q)).map_err(|e| e.to_string())
    }
    fn web_page(&self) -> Result<Option<(String, String, Vec<(u32, String)>)>, String> {
        Ok(self.current_web_page().map_err(|e| e.to_string())?.map(|(p, pages)| (p.url, p.title, pages)))
    }
    fn semantic(&self, query: &str, limit: usize) -> Result<Vec<(WorkSummary, Option<i64>)>, String> {
        // Tools run on the blocking pool, inside the runtime: wait for the async search here.
        let handle = tokio::runtime::Handle::try_current().map_err(|e| e.to_string())?;
        let hits = handle.block_on(self.vector_search(query, limit)).map_err(|e| e.to_string())?;
        let ids: Vec<i64> = hits.iter().map(|h| h.work_id).collect();
        let mut by_id: std::collections::HashMap<i64, WorkSummary> =
            self.store().works().summaries(&ids).map_err(|e| e.to_string())?.into_iter().map(|w| (w.id, w.into())).collect();
        Ok(hits.into_iter().filter_map(|h| by_id.remove(&h.work_id).map(|w| (w, h.page))).collect())
    }
}
