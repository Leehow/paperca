//! The reader's 框选翻译: the text in a box the user drew on a page, in Chinese. The UI reads
//! the box from the PDF's text layer; a scan has none, so [`Core::ocr_region`] reads it with
//! OCR. [`Core::translate`] streams the translation from the `bulk` model (`agent` when no
//! bulk model is chosen); [`Core::translate_box`] keeps it with the file, and the reader shows
//! a marker by the box to read it again.

use crate::{Core, Result, msg};
use paperca_llm::{ChatEvent, ChatRequest, Message};
use paperca_store::{Role, TranslationRow};
use std::ops::ControlFlow;
use std::path::PathBuf;

pub const PURPOSE_TRANSLATE: &str = "translate";

const SYSTEM: &str = "把用户给的学术论文片段翻译成简体中文。只输出译文，不加解释、标题或引号。\
术语按学科通行译法，必要时在译名后括注原文；公式、变量、单位、引用编号和人名照原样保留。\
片段来自 PDF 或 OCR，可能有断行、连字符断词或识别错字，按上下文理顺。原文已是中文就原样输出。";

/// Longest text sent for one translation (a page and a half of dense prose).
pub const MAX_TRANSLATE_CHARS: usize = 6000;

impl Core {
    /// OCR `region` (`[left, top, right, bottom]`, fractions of the page as shown) of page
    /// `page` of the file `sha`.
    pub async fn ocr_region(&self, sha: &str, page: u32, region: [f64; 4]) -> Result<String> {
        let path: PathBuf = self.library().blob_path(sha)?.ok_or_else(|| msg("没有这个文件"))?.into();
        let p = tokio::task::spawn_blocking(move || paperca_pdf::ocr_region(&path, page, region))
            .await
            .map_err(|e| msg(format!("OCR 失败：{e}")))?
            .map_err(|e| msg(format!("OCR 失败：{e}")))?;
        if let Some(e) = p.error {
            return Err(msg(format!("OCR 失败：{e}")));
        }
        Ok(p.text)
    }

    /// Translate the box `region` of page `page` of file `sha` whose text is `text` (see
    /// [`Core::translate`]), and keep it with the file.
    pub async fn translate_box(
        &self,
        sha: &str,
        page: u32,
        region: [f64; 4],
        text: &str,
        on_delta: impl FnMut(&str),
    ) -> Result<TranslationRow> {
        let (out, model) = self.translate(text, on_delta).await?;
        if out.trim().is_empty() {
            return Err(msg("模型没有给出译文"));
        }
        Ok(self.store().translations().add(sha, page.into(), region, text.trim(), out.trim(), Some(&model))?)
    }

    pub fn translations(&self, sha: &str) -> Result<Vec<TranslationRow>> {
        Ok(self.store().translations().for_blob(sha)?)
    }

    pub fn delete_translation(&self, id: i64) -> Result<()> {
        Ok(self.store().translations().delete(id)?)
    }

    /// Stream the Chinese translation of `text`, calling `on_delta` with each piece. Returns
    /// the whole translation and `provider/model`.
    pub async fn translate(&self, text: &str, mut on_delta: impl FnMut(&str)) -> Result<(String, String)> {
        let text = text.trim();
        if text.is_empty() {
            return Err(msg("框里没有文字"));
        }
        let text: String = text.chars().take(MAX_TRANSLATE_CHARS).collect();
        let (role, choice) = match self.model_role(Role::Bulk)? {
            Some(c) => (Role::Bulk, c),
            None => (Role::Agent, self.model_role(Role::Agent)?.ok_or_else(|| msg("还没有选模型：到设置的「模型」里选一个"))?),
        };
        let req = ChatRequest::new(vec![Message::System(SYSTEM.into()), Message::User(text)]);
        let mut out = String::new();
        self.chat_request(role, PURPOSE_TRANSLATE, &req, |ev| {
            if let ChatEvent::TextDelta(t) = ev {
                out.push_str(t);
                on_delta(t);
            }
            ControlFlow::Continue(())
        })
        .await?;
        Ok((out, format!("{}/{}", choice.provider_id, choice.model)))
    }
}
