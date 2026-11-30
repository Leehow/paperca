//! Live test: starts the real sidecar. Run with
//! `cargo test -p paperca-chooser --test live -- --ignored --nocapture`.

use std::time::Instant;

use paperca_chooser::{Chooser, ChooserConfig, ListingInfo};

fn li(name: &str, folder: &str, mb: f64) -> ListingInfo {
    ListingInfo {
        file_name: name.into(),
        folder_path: folder.into(),
        size_bytes: (mb * 1_048_576.0) as u64,
        ..Default::default()
    }
}

#[tokio::test]
#[ignore]
async fn live_listing_and_head() {
    let c = Chooser::new(ChooserConfig::default());
    let cases = [
        li("Cyberpunk RED Core.pdf", "Documents/TRPG", 120.0),
        li("dnd5edmg.pdf", "Documents/TRPG/dnd", 60.0),
        li("nature05994.pdf", "Documents/学习_icloud/搜集paper", 2.1),
        li("2026.10.14.759080v1.full.pdf", "Downloads", 3.4),
        li("中期考核报告.pdf", "Documents/学习_icloud", 0.8),
        li("Receipt-2527-1964-2.pdf", "Downloads", 0.05),
        li("Zhang2019_subtomogram_review.pdf", "Documents/学习_icloud/搜集paper", 4.0),
        li("博士学位论文-终稿.pdf", "Documents/学习_icloud/毕业", 9.0),
        li("基于深度学习的冷冻电镜颗粒挑选方法研究_李明.pdf", "Documents/学习_icloud/中文文献", 3.0),
        li("冷冻电子断层扫描技术的研究进展_王芳.pdf", "Downloads", 1.8),
        li("生物物理学报-2021-37(4)-312.pdf", "Downloads", 1.2),
        li("Call of Cthulhu 7e Keeper Rulebook.pdf", "Documents/TRPG/coc英文", 90.0),
        li("发票_20250312.pdf", "Documents", 0.1),
        li("lecture07_slides.pdf", "Documents/courses", 12.0),
        li("s41586-024-07488-9.pdf", "Documents/学习_icloud", 46.0),
    ];
    println!("{:<52} {:<10} {:>7} {:>6} {:>6}", "input", "label", "p_paper", "conf", "ms");
    let t_all = Instant::now();
    for l in &cases {
        let t = Instant::now();
        let v = c.likely_paper_from_listing(l).await.unwrap();
        println!(
            "{:<52} {:<10} {:>7.3} {:>6.2} {:>6}",
            l.file_name,
            v.label.as_str(),
            v.p_paper,
            v.confidence,
            t.elapsed().as_millis()
        );
    }
    println!("listing total {} ms", t_all.elapsed().as_millis());

    let heads = [
        ("nature05994.pdf", "Letters\nNature 446, 1-5 (2007)\nA genome-wide association study identifies new loci for body mass index\nAbstract: We report ..."),
        ("x.pdf", "bioRxiv preprint doi: https://doi.org/10.1101/2026.10.14.759080; this version posted October 15, 2026. Structure of a membrane complex by cryo-electron tomography. Posted without peer review."),
        ("y.pdf", "北京大学 博士学位论文 论文题目：基于深度学习的冷冻电镜图像分析 研究生姓名：李明 导师：张教授 2024年6月"),
        ("z.pdf", "INVOICE No. 20250312  Bill to: ...  Total amount due: 1,280.00  Payment terms: 30 days"),
        ("w.pdf", "Chapter 3: The Keeper's Role. In Call of Cthulhu the Keeper describes scenes and plays the non-player characters. Sanity rules ..."),
    ];
    for (name, h) in heads {
        let t = Instant::now();
        let d = c.doc_type_from_head(h, name).await.unwrap();
        println!(
            "head {:<18} -> {:?} p_paper={:.3} conf={:.2} {} ms",
            name,
            d.doc_type,
            d.p_paper,
            d.confidence,
            t.elapsed().as_millis()
        );
    }
    c.shutdown().await;
}
