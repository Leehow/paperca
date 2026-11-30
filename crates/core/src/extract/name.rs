//! Unresolved files the local judge could only see by name and left unsure: they have no
//! readable text (encrypted, damaged, or only pictures), so nothing else would ever look at
//! them. The `bulk` model judges them from the file name, folder, size and page count, a
//! closed choice. "Not scholarly" is recorded as the LLM's verdict (`decided_by = "llm"`,
//! reason `name`); anything else stays unsure for the user, with the attempt recorded so it is
//! not asked again at this version.

use super::{ExtractModel, ExtractReport};
use crate::library::Library;
use crate::pipeline::{Reporter, Stage};
use crate::Result;
use paperca_llm::{ChatRequest, Message};
use paperca_store::{ExtractOutcome, ExtractRecord, NameTask};
use serde_json::Value;

pub const PURPOSE_NAME: &str = "name_judge";
pub const NAME_PROMPT_VERSION: &str = "name-v1";

const SYSTEM: &str = r#"你在整理一个人的论文库。下面这个 PDF 读不出文字（可能加了密、文件损坏，或者只是图片），只能看文件名、所在文件夹、大小和页数。判断它是什么，只回答一个 JSON 对象：
{"kind": "paper" | "book" | "not_scholarly" | "unsure"}
- paper：学术论文、预印本、学位论文、会议论文、学术报告。
- book：学术书或其中一章。
- not_scholarly：游戏规则书和模组、地图、说明书、合同、票据、表格、照片等非学术文件。
- unsure：只凭这些看不出来。
没有把握就答 unsure。"#;

fn user(t: &NameTask) -> String {
    let p = std::path::Path::new(&t.path);
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let pages = t.page_count.map_or("不知道".to_string(), |n| n.to_string());
    format!("文件名：{name}\n文件夹：{folder}\n大小：{} KB\n页数：{pages}", t.size / 1024)
}

/// The kind from the reply, if it is one of the four.
fn parse(reply: &str) -> Option<String> {
    let start = reply.find('{')?;
    let end = reply.rfind('}')?;
    let v: Value = serde_json::from_str(reply.get(start..=end)?).ok()?;
    let k = v["kind"].as_str()?;
    matches!(k, "paper" | "book" | "not_scholarly" | "unsure").then(|| k.to_string())
}

impl Library {
    /// Judge the name-only unsure files (see the module doc).
    pub(crate) async fn name_pass(&self, model: &dyn ExtractModel, id: &str, rep: &Reporter, out: &mut ExtractReport) -> Result<()> {
        let version = format!("{NAME_PROMPT_VERSION}/{id}");
        let tasks = self.store.pipeline().name_judge_queue(&version)?;
        let total = tasks.len();
        for (i, t) in tasks.into_iter().enumerate() {
            if self.cancelled() {
                out.cancelled = true;
                break;
            }
            rep.progress(Stage::Extract, i, total, Some("按文件名判断".into()));
            let req = ChatRequest::new(vec![Message::System(SYSTEM.into()), Message::User(user(&t))]);
            let kind = match model.complete_for(PURPOSE_NAME, &req).await {
                Ok(reply) => parse(&reply),
                Err(e) => {
                    tracing::warn!("{PURPOSE_NAME}: {e}");
                    out.failed += 1;
                    continue;
                }
            };
            let Some(kind) = kind else {
                out.failed += 1;
                continue;
            };
            // Without text there is nothing to make a work from: anything but "not scholarly"
            // stays for the user.
            let not = kind == "not_scholarly";
            let r = ExtractRecord {
                version: version.clone(),
                outcome: if not { ExtractOutcome::NotPaper } else { ExtractOutcome::Rejected },
                reason: Some(if not { "llm".into() } else { format!("name: {kind}") }),
                doc_type: not.then(|| "not_scholarly".to_string()),
                p_paper: None,
                answer_json: Some(serde_json::json!({ "name_judge": kind }).to_string()),
                verified: false,
            };
            self.store.pipeline().set_extraction(&t.sha256, &r)?;
            if not {
                out.not_paper += 1;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_is_one_of_four_kinds() {
        assert_eq!(parse(r#"好的 {"kind": "not_scholarly"}"#).as_deref(), Some("not_scholarly"));
        assert_eq!(parse(r#"{"kind":"paper"}"#).as_deref(), Some("paper"));
        assert_eq!(parse(r#"{"kind":"invoice"}"#), None);
        assert_eq!(parse("no json"), None);
    }

    #[test]
    fn the_model_sees_name_folder_size_and_pages() {
        let t = NameTask { sha256: "x".into(), path: "/a/TRPG/规则书.pdf".into(), size: 2048, page_count: None };
        let u = user(&t);
        assert!(u.contains("规则书.pdf") && u.contains("/a/TRPG") && u.contains("2 KB") && u.contains("不知道"));
    }
}
