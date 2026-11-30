// In-browser stand-in for the Tauri backend, loaded only when `window.__TAURI__` is absent
// (plain `vite` dev server). Implements the M1 contract in docs/m1-ipc.md over sample data.
// URL switches: `?empty` starts with an unscanned library, `?many` repeats the sample to ~3000 rows.

import type {
  AgentContext,
  AgentEvent,
  ChatMsg,
  CustomProvider,
  DupGroup,
  IcloudLabel,
  IcloudResolved,
  IcloudVerdict,
  LibraryStats,
  OnboardingState,
  FolderChoice,
  OrganizedMove,
  OrganizeItem,
  OrganizePlan,
  Page,
  Progress,
  SearchHit,
  SortKey,
  UnresolvedGroup,
  UnresolvedPdf,
  WorkDetail,
  WorkSummary,
} from "./api";

const HOME = "/Users/demo";
const LIB = `${HOME}/Papers`;
const DAY = 86_400_000;
const NOW = Date.now();

type Seed = {
  title: string;
  authors: (string | [string, string])[]; // [name, orcid]
  year: number | null;
  venue: string | null;
  doi?: string;
  vol?: string;
  issue?: string;
  pages?: string;
  arxiv?: string;
  pmid?: string;
  cited?: number;
  abstract?: string;
  file?: string; // file name inside the library; defaults to a slug
  extra?: string[]; // further copies elsewhere
  verified?: boolean;
  src?: "crossref" | "openalex" | "arxiv" | "biorxiv" | "pdf";
  type?: string; // works.type; default journal-article
  publisher?: string;
  series?: string;
  isbns?: string[];
};

const SEEDS: Seed[] = [
  {
    title: "Cryo-Electron Tomography: Structural Biology in situ",
    authors: ["Friedrich Förster", "Wolfgang Baumeister"],
    year: 2024, venue: null, doi: "10.1007/978-3-031-51171-4",
    type: "book", publisher: "Springer International Publishing", series: "Focus on Structural Biology",
    isbns: ["9783031511707", "9783031511714"], cited: 17,
    file: "978-3-031-51171-4.pdf",
  },
  {
    title: "Highly accurate protein structure prediction with AlphaFold",
    authors: [["John Jumper", "0000-0001-6169-6580"], "Richard Evans", "Alexander Pritzel", "Tim Green", "Michael Figurnov", "Olaf Ronneberger", "Kathryn Tunyasuvunakool", "Demis Hassabis"],
    year: 2021, venue: "Nature", doi: "10.1038/s41586-021-03819-2", vol: "596", issue: "7873", pages: "583–589", cited: 28411,
    abstract: "Proteins are essential to life, and knowing their structure helps explain how they work. This paper describes a neural network that predicts the three-dimensional coordinates of all heavy atoms of a protein from its amino-acid sequence, reaching accuracy competitive with experimental structures in most cases during the CASP14 assessment. The architecture combines evolutionary, physical and geometric constraints and refines its own predictions iteratively.",
    extra: [`${HOME}/Downloads/s41586-021-03819-2.pdf`],
  },
  {
    title: "Accurate structure prediction of biomolecular interactions with AlphaFold 3",
    authors: ["Josh Abramson", "Jonas Adler", "Jack Dunger", "Richard Evans", "Tim Green", "Alexander Pritzel", "Olaf Ronneberger", "John Jumper"],
    year: 2024, venue: "Nature", doi: "10.1038/s41586-024-07487-w", vol: "630", issue: "8016", pages: "493–500", cited: 3120,
    abstract: "An updated diffusion-based architecture predicts the joint structure of complexes containing proteins, nucleic acids, small molecules, ions and modified residues. The model improves markedly over specialised tools for protein–ligand and protein–nucleic acid interactions, showing that high accuracy across biomolecular space is possible within a single framework.",
  },
  {
    title: "New tools for automated high-resolution cryo-EM structure determination in RELION-3",
    authors: [["Jasenko Zivanov", "0000-0001-8407-0759"], "Takanori Nakane", "Björn O Forsberg", "Dari Kimanius", "Wim JH Hagen", "Erik Lindahl", ["Sjors HW Scheres", "0000-0002-0462-6540"]],
    year: 2018, venue: "eLife", doi: "10.7554/eLife.42166", vol: "7", pages: "e42166", cited: 4790,
    abstract: "This release adds Bayesian per-particle motion correction, estimation of higher-order aberrations and per-particle defocus, and a wrapper for parallel execution of the full workflow. Together these improvements raise resolution for a range of test data sets and reduce the expert intervention needed to process a single-particle cryo-EM data set end to end.",
    file: "Zivanov 2018 RELION-3 eLife.pdf",
  },
  {
    title: "cryoSPARC: algorithms for rapid unsupervised cryo-EM structure determination",
    authors: ["Ali Punjani", "John L Rubinstein", "David J Fleet", "Marcus A Brubaker"],
    year: 2017, venue: "Nature Methods", doi: "10.1038/nmeth.4169", vol: "14", issue: "3", pages: "290–296", cited: 6930,
    abstract: "Stochastic gradient descent for ab initio reconstruction and a branch-and-bound search for high-resolution refinement let single-particle structures be determined without prior models, in minutes on a single workstation rather than days on a cluster.",
    extra: [`${HOME}/Downloads/nmeth.4169.pdf`, `${HOME}/Desktop/to read/nmeth.4169 (1).pdf`],
  },
  {
    title: "Real-time cryo-electron microscopy data preprocessing with Warp",
    authors: [["Dimitry Tegunov", "0000-0002-2357-2464"], "Patrick Cramer"],
    year: 2019, venue: "Nature Methods", doi: "10.1038/s41592-019-0580-y", vol: "16", issue: "11", pages: "1146–1152", cited: 1580,
    abstract: "Warp automates motion correction, CTF estimation, particle picking with a deep convolutional network and denoising while data are still being collected, so problems with a session become visible in time to change course.",
  },
  {
    title: "Multi-particle cryo-EM refinement with M visualizes ribosome-antibiotic complex at 3.5 Å in cells",
    authors: ["Dimitry Tegunov", "Liang Xue", "Christian Dienemann", "Patrick Cramer", "Julia Mahamid"],
    year: 2021, venue: "Nature Methods", doi: "10.1038/s41592-020-01054-7", vol: "18", issue: "2", pages: "186–193", cited: 512,
    abstract: "M jointly refines tilt-series alignment, deformation and particle poses across multiple particle species in tomographic data. Applied to Mycoplasma pneumoniae cells it resolves the ribosome bound to an antibiotic at near-atomic resolution in situ.",
  },
  {
    title: "Visualizing translation dynamics at atomic detail inside a bacterial cell",
    authors: ["Liang Xue", "Swantje Lenz", "Maria Zimmermann-Kogadeeva", "Dimitry Tegunov", "Patrick Cramer", "Peer Bork", "Juri Rappsilber", ["Julia Mahamid", "0000-0001-6968-041X"]],
    year: 2022, venue: "Nature", doi: "10.1038/s41586-022-05255-2", vol: "610", issue: "7930", pages: "205–211", cited: 196,
    abstract: "Cryo-electron tomography of antibiotic-treated Mycoplasma pneumoniae cells, combined with subtomogram classification, captures ribosomes in many functional states inside the cell and shows how translation elongation is distributed and perturbed in situ.",
  },
  {
    title: "In-cell architecture of the nuclear pore and snapshots of its turnover",
    authors: ["Matteo Allegretti", "Christian E Zimmerli", "Vasileios Rantos", "Florian Wilfling", "Paolo Ronchi", "Herman KH Fung", "Martin Beck"],
    year: 2020, venue: "Nature", doi: "10.1038/s41586-020-2670-5", vol: "586", issue: "7831", pages: "796–800", cited: 260,
    abstract: "Subtomogram averaging of nuclear pores in yeast cells under different conditions reveals a dilated in-cell scaffold and identifies structural intermediates of pore turnover, linking architecture to autophagic degradation.",
  },
  {
    title: "Computer visualization of three-dimensional image data using IMOD",
    authors: ["James R Kremer", "David N Mastronarde", "J Richard McIntosh"],
    year: 1996, venue: "Journal of Structural Biology", doi: "10.1006/jsbi.1996.0013", vol: "116", issue: "1", pages: "71–76", cited: 9800,
    abstract: "Describes a package for modelling and displaying three-dimensional image data from serial sections and tomographic reconstructions, with tools for contour tracing, mesh generation and interactive viewing.",
  },
  {
    title: "MotionCor2: anisotropic correction of beam-induced motion for improved cryo-electron microscopy",
    authors: ["Shawn Q Zheng", "Eugene Palovcak", "Jean-Paul Armache", "Kliment A Verba", "Yifan Cheng", "David A Agard"],
    year: 2017, venue: "Nature Methods", doi: "10.1038/nmeth.4193", vol: "14", issue: "4", pages: "331–332", cited: 6100,
  },
  {
    title: "CTFFIND4: Fast and accurate defocus estimation from electron micrographs",
    authors: ["Alexis Rohou", "Nikolaus Grigorieff"],
    year: 2015, venue: "Journal of Structural Biology", doi: "10.1016/j.jsb.2015.08.008", vol: "192", issue: "2", pages: "216–221", cited: 5600,
    abstract: "A rewrite of the CTF estimation program with faster search, detection of additional phase shifts from phase plates, and a goodness-of-fit estimate reported as the resolution to which Thon rings are detected.",
  },
  {
    title: "Positive-unlabeled convolutional neural networks for particle picking in cryo-electron micrographs",
    authors: ["Tristan Bepler", "Andrew Morin", "Micah Rapp", "Julia Brasch", "Lawrence Shapiro", "Alex J Noble", "Bonnie Berger"],
    year: 2019, venue: "Nature Methods", doi: "10.1038/s41592-019-0575-8", vol: "16", issue: "11", pages: "1153–1160", cited: 980,
    abstract: "Topaz trains particle pickers from sparsely labelled micrographs by treating unlabelled regions as a mixture of positives and negatives, which finds more particles, including rare views, than template or fully supervised methods.",
  },
  {
    title: "SPHIRE-crYOLO is a fast and accurate fully automated particle picker for cryo-EM",
    authors: ["Thorsten Wagner", "Felipe Merino", "Markus Stabrin", "Toshio Moriya", "Claudia Antoni", "Amir Apelbaum", "Philine Hagel", "Oleg Sitsel", "Tobias Raisch", "Daniel Prumbaum", "Dennis Quentin", "Daniel Roderer", "Sebastian Tacke", "Birte Siebolds", "Evelyn Schubert", "Tanvir R Shaikh", "Pascal Lill", "Christos Gatsogiannis", "Stefan Raunser"],
    year: 2019, venue: "Communications Biology", doi: "10.1038/s42003-019-0437-z", vol: "2", pages: "218", cited: 1150,
  },
  {
    title: "AreTomo: An integrated software package for automated marker-free, motion-corrected cryo-electron tomographic alignment and reconstruction",
    authors: ["Shawn Zheng", "Georg Wolff", "Garrett Greenan", "Zhen Chen", "Frank GA Faas", "Montserrat Bárcena", "Abraham J Koster", "Yifan Cheng", "David A Agard"],
    year: 2022, venue: "Journal of Structural Biology: X", doi: "10.1016/j.yjsbx.2022.100068", vol: "6", pages: "100068", cited: 240,
    abstract: "Patch-based local motion correction and marker-free alignment of tilt series run fast enough on GPUs to keep pace with data collection, removing a bottleneck between acquisition and subtomogram averaging.",
    file: "AreTomo_JSBX_2022_final_accepted_manuscript_with_supplementary_information_v3.pdf",
  },
  {
    title: "Dynamo: A flexible, user-friendly development tool for subtomogram averaging of cryo-EM data in high-performance computing environments",
    authors: ["Daniel Castaño-Díez", "Mikhail Kudryashev", "Marcel Arheit", "Henning Stahlberg"],
    year: 2012, venue: "Journal of Structural Biology", doi: "10.1016/j.jsb.2011.12.017", vol: "178", issue: "2", pages: "139–151", cited: 820,
  },
  {
    title: "EMAN2: An extensible image processing suite for electron microscopy",
    authors: ["Guang Tang", "Liwei Peng", "Philip R Baldwin", "Deepinder S Mann", "Wen Jiang", "Ian Rees", "Steven J Ludtke"],
    year: 2007, venue: "Journal of Structural Biology", doi: "10.1016/j.jsb.2006.05.009", vol: "157", issue: "1", pages: "38–46", cited: 4400,
  },
  {
    title: "UCSF ChimeraX: Meeting modern challenges in visualization and analysis",
    authors: ["Thomas D Goddard", "Conrad C Huang", "Elaine C Meng", "Eric F Pettersen", "Gregory S Couch", "John H Morris", "Thomas E Ferrin"],
    year: 2018, venue: "Protein Science", doi: "10.1002/pro.3235", vol: "27", issue: "1", pages: "14–25", cited: 5300,
    abstract: "ChimeraX is the successor to UCSF Chimera, rewritten for large structures, virtual reality and fast rendering of cryo-EM maps, with a command-line driven design and Python extensibility.",
  },
  {
    title: "Features and development of Coot",
    authors: ["Paul Emsley", "Bernhard Lohkamp", "William G Scott", "Kevin Cowtan"],
    year: 2010, venue: "Acta Crystallographica Section D", doi: "10.1107/S0907444910007493", vol: "66", issue: "4", pages: "486–501", cited: 29000,
  },
  {
    title: "Real-space refinement in PHENIX for cryo-EM and crystallography",
    authors: ["Pavel V Afonine", "Billy K Poon", "Randy J Read", "Oleg V Sobolev", "Thomas C Terwilliger", "Alexandre Urzhumtsev", "Paul D Adams"],
    year: 2018, venue: "Acta Crystallographica Section D", doi: "10.1107/S2059798318006551", vol: "74", issue: "6", pages: "531–544", cited: 3800,
  },
  {
    title: "Evolutionary-scale prediction of atomic-level protein structure with a language model",
    authors: ["Zeming Lin", "Halil Akin", "Roshan Rao", "Brian Hie", "Zhongkai Zhu", "Wenting Lu", "Nikita Smetanin", "Alexander Rives"],
    year: 2023, venue: "Science", doi: "10.1126/science.ade2574", vol: "379", issue: "6637", pages: "1123–1130", cited: 2700,
    abstract: "A protein language model scaled to billions of parameters learns enough about structure that atomic coordinates can be read out directly from its internal representations, fast enough to fold hundreds of millions of metagenomic sequences.",
  },
  {
    title: "CryoDRGN: reconstruction of heterogeneous cryo-EM structures using neural networks",
    authors: ["Ellen D Zhong", "Tristan Bepler", "Bonnie Berger", "Joseph H Davis"],
    year: 2021, venue: "Nature Methods", doi: "10.1038/s41592-020-01049-4", vol: "18", issue: "2", pages: "176–185", cited: 640,
    abstract: "A variational autoencoder with a coordinate-based decoder learns a continuous latent space of conformations directly from particle images, recovering both discrete states and continuous motions without predefined classes.",
  },
  {
    title: "Isotropic reconstruction for electron tomography with deep learning",
    authors: ["Yun-Tao Liu", "Heng Zhang", "Hui Wang", "Chang-Lu Tao", "Guo-Qiang Bi", "Z Hong Zhou"],
    year: 2022, venue: "Nature Communications", doi: "10.1038/s41467-022-33957-8", vol: "13", pages: "6482", cited: 160,
    abstract: "IsoNet iteratively fills the missing wedge and denoises tomograms with a U-Net trained only on the tomogram itself, producing more isotropic reconstructions of cellular structures.",
    file: "IsoNet.pdf",
  },
  {
    title: "Convolutional networks for supervised mining of molecular patterns within cellular context",
    authors: ["Emmanuel Moebel", "Antonio Martinez-Sanchez", "Lorenz Lamm", "Ricardo D Righetto", "Wojciech Wietrzynski", "Sahradha Albert", "Damien Larivière", "Eric Fourmentin", "Stefan Pfeffer", "Julio Ortiz", "Wolfgang Baumeister", "Tingying Peng", "Benjamin D Engel", "Charles Kervrann"],
    year: 2021, venue: "Nature Methods", doi: "10.1038/s41592-021-01275-4", vol: "18", issue: "11", pages: "1386–1394", cited: 120,
  },
  {
    title: "Automated model building and protein identification in cryo-EM maps",
    authors: ["Kiarash Jamali", "Lukas Käll", "Rui Zhang", "Alan Brown", "Dari Kimanius", "Sjors HW Scheres"],
    year: 2024, venue: "Nature", doi: "10.1038/s41586-024-07215-4", vol: "628", issue: "8007", pages: "450–457", cited: 210,
    abstract: "ModelAngelo combines cryo-EM density, sequence and geometry in a graph neural network to build atomic models automatically, with quality comparable to expert-built models and the ability to identify unknown proteins from the map alone.",
  },
  {
    title: "Learning structural heterogeneity from cryo-electron sub-tomograms with tomoDRGN",
    authors: ["Barrett M Powell", "Joseph H Davis"],
    year: 2023, venue: "bioRxiv", doi: "10.1101/2023.05.31.542975", cited: 18, src: "biorxiv", verified: false,
    abstract: "Extends neural heterogeneous reconstruction to subtomograms by treating each particle as a set of tilt images, revealing compositional and conformational variability of ribosomes inside cells.",
    file: "2023.05.31.542975v1.full.pdf",
  },
  {
    title: "Cryo-CARE: Content-Aware Image Restoration for Cryo-Transmission Electron Microscopy Data",
    authors: ["Tim-Oliver Buchholz", "Mareike Jordan", "Gaia Pigino", "Florian Jug"],
    year: 2019, venue: "2019 IEEE 16th International Symposium on Biomedical Imaging (ISBI 2019)", doi: "10.1109/ISBI.2019.8759519", pages: "502–506", cited: 260,
    arxiv: "1810.05420", src: "arxiv",
  },
  {
    title: "冷冻电子断层成像技术及其在原位结构生物学中的应用",
    authors: ["张晓明", "李文静", "王建国"],
    year: 2021, venue: "生物化学与生物物理进展", vol: "48", issue: "7", pages: "745–760", src: "pdf", verified: false,
    abstract: "冷冻电子断层成像可以在接近生理状态下观察细胞内大分子复合物的三维结构。本文回顾了样品制备（聚焦离子束减薄）、倾转系列采集、三维重构和子断层平均等关键步骤，讨论了缺失楔、低信噪比等限制，并展望了与光电关联成像结合的发展方向。",
    file: "冷冻电子断层成像技术及其在原位结构生物学中的应用.pdf",
  },
  {
    title: "基于深度学习的冷冻电镜颗粒挑选方法综述",
    authors: ["陈思远", "刘洋"],
    year: 2023, venue: "中国科学：生命科学", vol: "53", issue: "4", pages: "512–528", src: "openalex",
    abstract: "颗粒挑选是单颗粒冷冻电镜数据处理的第一步，直接影响后续重构的分辨率。本文按监督方式把现有方法分为模板匹配、全监督、弱监督和自监督四类，比较了它们在低信噪比、颗粒聚集和取向偏好情况下的表现。",
  },
  {
    title: "单颗粒冷冻电镜三维重构中的构象异质性分析",
    authors: ["赵一鸣", "孙立", "周婷婷", "黄海"],
    year: 2022, venue: "物理学报", vol: "71", issue: "12", pages: "128701", src: "pdf",
  },
  {
    title: "Ab initio cryo-ET subtomogram averaging of membrane proteins in native vesicles at sub-nanometre resolution",
    authors: ["Mira Lindqvist", "Tomasz Okafor", "Hana Reyes"],
    year: null, venue: null, src: "pdf", verified: false,
    file: "draft_v7_ML_comments.pdf",
  },
];

// Sample classifications for the discipline tree, one per seed (index, not the title).
// `null` stays unclassified so the tree shows 「未分类」.
const FIELD_BY_SEED: ({ discipline: string; subfield: string } | null)[] = [
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "生物学", subfield: "蛋白质结构预测" },
  { discipline: "生物学", subfield: "蛋白质结构预测" },
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "计算机科学", subfield: "科学可视化" },
  null,
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "计算机科学", subfield: "机器学习" },
  { discipline: "计算机科学", subfield: "机器学习" },
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "生物学", subfield: "冷冻电镜" },
  { discipline: "计算机科学", subfield: "科学可视化" },
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "生物学", subfield: "蛋白质结构预测" },
  { discipline: "计算机科学", subfield: "机器学习" },
  { discipline: "计算机科学", subfield: "机器学习" },
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "计算机科学", subfield: "机器学习" },
  { discipline: "计算机科学", subfield: "机器学习" },
  { discipline: "生物学", subfield: "结构生物学" },
  { discipline: "计算机科学", subfield: "机器学习" },
  { discipline: "物理学", subfield: "生物物理" },
  null,
];

// ── State ──

const params = new URLSearchParams(location.search);
let empty = params.has("empty");
const REPEAT = params.has("many") ? 100 : 1;

function slug(s: Seed) {
  const first = typeof s.authors[0] === "string" ? s.authors[0] : s.authors[0][0];
  const last = first.split(" ").pop() ?? first;
  return `${last} ${s.year ?? "n.d."} ${s.title.slice(0, 48).replace(/[/:]/g, " ").trim()}.pdf`;
}

function build(): WorkDetail[] {
  const out: WorkDetail[] = [];
  for (let r = 0; r < REPEAT; r++) {
    SEEDS.forEach((s, i) => {
      const id = r * SEEDS.length + i + 1;
      const authors = s.authors.map((a) => (typeof a === "string" ? { display: a, orcid: null } : { display: a[0], orcid: a[1] }));
      const name = s.file ?? slug(s);
      const main = `${LIB}/${s.year ?? "未注明年份"}/${name}`;
      const paths = [main, ...(s.extra ?? [])];
      const src = s.src ?? "crossref";
      const conf = src === "pdf" ? 0.62 : null;
      out.push({
        id,
        title: r === 0 ? s.title : `${s.title} (${r + 1})`,
        first_author: authors[0]?.display ?? null,
        author_count: authors.length,
        year: s.year,
        venue: s.venue,
        doi: s.doi ?? null,
        has_abstract: !!s.abstract,
        added_at: NOW - (i * 3 + r * 97) * DAY * 0.7 - i * 3_600_000,
        file_count: paths.length,
        work_type: s.type ?? "journal-article",
        publisher: s.publisher ?? null,
        isbns: s.isbns ?? [],
        series: s.series ?? null,
        authors,
        abstract_text: s.abstract ?? null,
        volume: s.vol ?? null,
        issue: s.issue ?? null,
        pages: s.pages ?? null,
        arxiv_id: s.arxiv ?? null,
        pmid: s.pmid ?? null,
        pmcid: null,
        oa_url: null,
        cited_by_count: s.cited ?? null,
        published_version_doi: null,
        verified: s.verified ?? true,
        files: paths.map((p, k) => ({ path: p, present: !(i === 6 && k === 0), size: 1_200_000 + ((i * 7919 + k * 104729) % 9_000_000), sha256: `${(id * 2654435761).toString(16).padStart(8, "0")}${"0".repeat(56)}` })),
        provenance: [
          { field: "title", source: src, confidence: conf },
          { field: "authors", source: src, confidence: conf },
          { field: "year", source: src, confidence: conf },
          ...(s.venue ? [{ field: "venue", source: src, confidence: conf }] : []),
          ...(s.doi ? [{ field: "doi", source: src === "crossref" ? "pdf" : src, confidence: null }] : []),
          ...(s.abstract ? [{ field: "abstract", source: src === "crossref" ? "openalex" : src, confidence: null }] : []),
          ...(s.cited ? [{ field: "cited_by_count", source: "openalex", confidence: null }] : []),
        ],
      });
    });
  }
  return out;
}

let works: WorkDetail[] = empty ? [] : build();
let lastScan: number | null = empty ? null : NOW - 2 * 3_600_000;

// Downloads organizer: the first few sample works also sit in ~/Downloads under download names.
const DL = `${HOME}/Downloads`;
let organized: OrganizedMove[] = [];
const folderChoices: Record<string, FolderChoice | null> = {};
let moveSeq = 1;
function organizePlan(): OrganizePlan {
  const gone = new Set(organized.map((m) => m.from_path));
  const items: OrganizeItem[] = works.slice(0, 6).flatMap((w, i): OrganizeItem[] => {
    const path = `${DL}/${i === 1 ? "1-s2.0-S1047847721001090-main" : i === 2 ? "s41586-021-03819-2" : `download (${i})`}.pdf`;
    if (gone.has(path)) return [];
    const dup = i === 4;
    return [{
      path, file_name: path.split("/").pop()!, size: 2_400_000, work: summary(w),
      action: dup ? "trash" : "move",
      to_path: dup ? null : `${LIB}/${w.year ?? "_no-year"}/${(w.first_author ?? "").split(" ").pop()}${w.year ?? ""}-${w.title.slice(0, 40).replace(/[^\p{L}\p{N}]+/gu, "-")}.pdf`,
      library_copy: dup ? w.files[0]?.path ?? null : null,
      verified: i !== 3,
    }];
  });
  const folders = [
    { path: `${DL}/论文集`, name: "论文集", choice: folderChoices[`${DL}/论文集`] ?? null, papers: 13, pdfs: 30 },
    { path: `${DL}/NMJ`, name: "NMJ", choice: folderChoices[`${DL}/NMJ`] ?? null, papers: 11, pdfs: 13 },
  ].sort((a, b) => Number(a.choice !== null) - Number(b.choice !== null));
  return { folder: DL, library_root: LIB, items, unrecognized: 7, settling: 1, folders };
}
let running = false;
let cancelled = false;

type Judged = Pick<UnresolvedPdf, "doc_type" | "label" | "p_paper" | "confidence" | "decided_by">;
const J = (decided_by: Judged["decided_by"], p: number, doc_type: string | null = null): Judged => ({
  decided_by,
  p_paper: p,
  confidence: decided_by === "identifier" ? 0.95 : 0.7,
  doc_type,
  label: p >= 0.6 ? "paper" : p <= 0.25 ? "not_paper" : "unsure",
});
const NOT_JUDGED: Judged = { doc_type: null, label: null, p_paper: null, confidence: null, decided_by: null };

const UNRESOLVED: UnresolvedPdf[] = (
  [
    { sha256: "a1", path: `${HOME}/Downloads/scan0034.pdf`, page_count: 12, text_quality: "empty", pdf_title: null, reason: "no identifier", ...J("name", 0.41) },
    { sha256: "a2", path: `${HOME}/Downloads/1-s2.0-S1047847721000010-main.pdf`, page_count: 9, text_quality: "good", pdf_title: "Subtomogram averaging in Dynamo: a practical guide", reason: "lookup failed", ...J("head", 0.93, "journal_article") },
    { sha256: "a3", path: `${HOME}/Documents/组会/2024-03-12 文献汇报 冷冻电镜样品制备 最终版.pdf`, page_count: 38, text_quality: "good", pdf_title: null, reason: "no identifier", ...J("head", 0.06, "report_or_slides") },
    { sha256: "a4", path: `${HOME}/Papers/2020/Nature_2020_supplementary.pdf`, page_count: 64, text_quality: "good", pdf_title: "Supplementary Information", reason: "title mismatch", ...J("head", 0.03, "supplementary_material") },
    { sha256: "a5", path: `${HOME}/Desktop/to read/thesis_chapter3_tomography_methods_and_results_FINAL_revised.pdf`, page_count: 51, text_quality: "poor", pdf_title: "Chapter 3", reason: "no identifier", ...J("head", 0.55, "thesis") },
    { sha256: "a6", path: `${HOME}/Downloads/broken-download.pdf`, page_count: null, text_quality: null, pdf_title: null, reason: "unreadable", ...NOT_JUDGED },
    { sha256: "a7", path: `${HOME}/Downloads/krios_g4_user_manual_rev2.pdf`, page_count: 212, text_quality: "good", pdf_title: "Krios G4 Cryo-TEM User Manual", reason: "no identifier", ...J("head", 0.04, "report_or_slides") },
    { sha256: "a8", path: `${HOME}/Downloads/nature12345.pdf`, page_count: 7, text_quality: "good", pdf_title: "Structure of the native supercoiled flagellar hook", reason: "lookup failed", ...J("identifier", 0.95) },
    { sha256: "a9", path: `${HOME}/Downloads/2302.04761.pdf`, page_count: 14, text_quality: "good", pdf_title: null, reason: "lookup failed", ...J("identifier", 0.95) },
    { sha256: "b1", path: `${HOME}/Downloads/克苏鲁的呼唤 守秘人规则书.pdf`, page_count: 320, text_quality: "good", pdf_title: null, reason: "no identifier", ...J("head", 0.02, "not_scholarly") },
  ] as Omit<UnresolvedPdf, "user_verdict" | "extract_outcome" | "extract_reason" | "meta_state">[]
).map((u) => ({
  ...u,
  user_verdict: null,
  extract_outcome: null,
  extract_reason: null,
  meta_state: u.reason === "lookup failed" || u.reason === "title mismatch" ? "unresolved" : "skipped",
}));

/** Files that left the list (不是论文, or adopted as a work) stay addressable by sha. */
const knownFiles = new Map<string, UnresolvedPdf>(UNRESOLVED.map((u) => [u.sha256, u]));
const adopted = new Map<string, number>();

function groupOf(u: UnresolvedPdf): UnresolvedGroup {
  if (u.user_verdict === "paper" || u.user_verdict === "book") return "likely";
  if (u.decided_by && u.doc_type === "supplementary_material") return "supplement";
  if (u.label === "paper") return "likely";
  if (u.label === "not_paper") return "not_paper";
  return "unsure";
}

function verdictBody(u: UnresolvedPdf, started: boolean) {
  return {
    sha256: u.sha256,
    path: u.path,
    name: u.path.split("/").pop() ?? u.path,
    verdict: u.user_verdict,
    work_id: adopted.get(u.sha256) ?? null,
    extract_outcome: u.extract_outcome,
    extract_reason: u.extract_reason,
    meta_state: u.meta_state,
    text_quality: u.text_quality,
    started,
  };
}

async function finishVerdict(sha: string, verdict: "paper" | "book") {
  while (running) await wait(200);
  const u = UNRESOLVED.find((x) => x.sha256 === sha);
  if (!u || u.user_verdict !== verdict) {
    emit("pipeline-progress", { stage: "done", done: 1, total: 1, message: null });
    return;
  }
  emit("pipeline-progress", { stage: "metadata", done: 0, total: 1, message: null });
  await wait(280);
  if (u.user_verdict !== verdict) return;
  emit("pipeline-progress", { stage: "extract", done: 0, total: 1, message: null });
  await wait(280);
  if (u.user_verdict !== verdict) return;
  if (!u.text_quality || u.text_quality === "empty") {
    u.meta_state = "skipped";
    u.extract_outcome = "rejected";
    u.extract_reason = "no readable text";
  } else if (!adopted.has(sha)) {
    const id = Math.max(0, ...works.map((w) => w.id)) + 1;
    const name = u.path.split("/").pop() ?? "未命名";
    const title = u.pdf_title || name.replace(/\.pdf$/i, "");
    works.unshift({
      id,
      title,
      first_author: null,
      author_count: 0,
      year: null,
      venue: null,
      doi: null,
      has_abstract: false,
      added_at: Date.now(),
      file_count: 1,
      work_type: verdict === "book" ? "book" : "journal-article",
      publisher: null,
      authors: [],
      abstract_text: null,
      volume: null,
      issue: null,
      pages: null,
      arxiv_id: null,
      pmid: null,
      pmcid: null,
      oa_url: null,
      cited_by_count: null,
      published_version_doi: null,
      isbns: [],
      series: null,
      verified: false,
      files: [{ path: u.path, present: true, size: 1_000_000, sha256: u.sha256 }],
      provenance: [{ field: "title", source: "user", confidence: null }],
    });
    adopted.set(sha, id);
    const idx = UNRESOLVED.findIndex((x) => x.sha256 === sha);
    if (idx >= 0) UNRESOLVED.splice(idx, 1);
  }
  emit("pipeline-progress", { stage: "done", done: 1, total: 1, message: null });
  emit("library-changed", null);
}

function unresolvedPage(group: UnresolvedGroup | null, offset: number, limit: number) {
  const items = (lastScan ? UNRESOLVED : [])
    .filter((u) => group === null || groupOf(u) === group)
    .sort((x, y) => (y.p_paper ?? -1) - (x.p_paper ?? -1));
  return page(items, offset, limit);
}

const DUPS: DupGroup[] = [
  { sha256: "d1", size: 48_400_000, paths: [`${HOME}/Papers/2019/Tegunov 2019 Warp.pdf`, `${HOME}/Downloads/s41592-019-0580-y.pdf`, `${HOME}/Desktop/Warp.pdf`] },
  { sha256: "d2", size: 6_100_000, paths: [`${LIB}/2017/Punjani 2017 cryoSPARC algorithms for rapid unsupervised cryo-EM.pdf`, `${HOME}/Downloads/nmeth.4169.pdf`, `${HOME}/Desktop/to read/nmeth.4169 (1).pdf`] },
  { sha256: "d3", size: 21_800_000, paths: [`${LIB}/2021/Jumper 2021 Highly accurate protein structure prediction with AlphaF.pdf`, `${HOME}/Downloads/s41586-021-03819-2.pdf`] },
  { sha256: "d4", size: 2_300_000, paths: [`${HOME}/Documents/组会/2023-11 文献汇报/IsoNet.pdf`, `${LIB}/2022/IsoNet.pdf`] },
];

// ── iCloud placeholders (sample listing; `?noicloud` shows the empty state) ──

const ICLOUD_ROOT = "~/Library/Mobile Documents/com~apple~CloudDocs";
const ICLOUD_SAMPLE: [folder: string, name: string, mb: number, p: number][] = [
  ["Papers to read", "Jumper2021 Highly accurate protein structure prediction.pdf", 21.8, 0.98],
  ["Papers to read", "nature12345.pdf", 7.4, 0.93],
  ["Papers to read", "s41592-019-0580-y.pdf", 48.4, 0.96],
  ["Papers to read", "nmeth.4169.pdf", 6.1, 0.95],
  ["Papers to read", "RELION-3 elife-42166-v2.pdf", 12.9, 0.97],
  ["Papers to read", "Supplementary Information.pdf", 3.2, 0.41],
  ["Papers to read", "2021.05.14.444213v2.full.pdf", 9.8, 0.94],
  ["Papers to read", "cryoDRGN2 Ab initio neural reconstruction.pdf", 18.3, 0.96],
  ["组会/2023-11 文献汇报", "IsoNet.pdf", 2.3, 0.9],
  ["组会/2023-11 文献汇报", "汇报 slides 终稿.pdf", 15.6, 0.07],
  ["组会/2023-11 文献汇报", "冷冻电镜单颗粒分析综述.pdf", 5.5, 0.88],
  ["组会/2023-11 文献汇报", "scan0042.pdf", 31.7, 0.52],
  ["组会/2023-11 文献汇报", "Warp Tegunov 2019.pdf", 48.4, 0.97],
  ["学位论文", "博士学位论文 终稿 v7.pdf", 74.2, 0.62],
  ["学位论文", "Chen2019 PhD thesis.pdf", 38.0, 0.81],
  ["TRPG/规则书", "克苏鲁的呼唤 第七版 守秘人规则书.pdf", 92.5, 0.02],
  ["TRPG/规则书", "COC 模组 山之疯狂.pdf", 41.3, 0.03],
  ["TRPG/规则书", "DND5E Player's Handbook.pdf", 120.4, 0.02],
  ["TRPG/规则书", "角色卡模板.pdf", 0.8, 0.01],
  ["报销/2024", "发票 20240312 滴滴.pdf", 0.2, 0.01],
  ["报销/2024", "出差审批单.pdf", 0.3, 0.01],
  ["报销/2024", "酒店发票 北京.pdf", 0.4, 0.01],
  ["Documents", "合同 租房 2023.pdf", 1.2, 0.02],
  ["Documents", "Manual MacBook.pdf", 6.8, 0.06],
  ["Documents", "report_final_v3.pdf", 2.9, 0.47],
  ["Documents", "download (1).pdf", 1.6, 0.5],
];
// Names carrying an identifier are settled as papers by the identifier (no model call) and get
// their record looked up before any download; supplements are their own kind.
const MOCK_RESOLVED: Record<string, IcloudResolved> = {
  "s41592-019-0580-y.pdf": { title: "Real-time cryo-electron microscopy data preprocessing with Warp", doi: "10.1038/s41592-019-0580-y", year: 2019, first_author: "Tegunov", verified: false },
  "nmeth.4169.pdf": { title: "cryoSPARC: algorithms for rapid unsupervised cryo-EM structure determination", doi: "10.1038/nmeth.4169", year: 2017, first_author: "Punjani", verified: false },
  "2021.05.14.444213v2.full.pdf": { title: "Structure of the native supercoiled flagellar hook", doi: "10.1101/2021.05.14.444213", year: 2021, first_author: "Kato", verified: false },
};
const ICLOUD_FILES = (params.has("noicloud") ? [] : ICLOUD_SAMPLE).map(([folder, name, mb, p]) => {
  const folderPath = `${ICLOUD_ROOT}/${folder}`;
  const byId = /^(s\d{5}-|nmeth\.|nature\d|\d{4}\.\d{2}\.\d{2}\.)/.test(name);
  const supplementary = /Supplementary/.test(name);
  const label: IcloudLabel = byId ? "paper" : supplementary ? "not_paper" : p >= 0.8 ? "paper" : p <= 0.15 ? "not_paper" : "unsure";
  return {
    path: `${folderPath.replace("~", HOME)}/${name}`,
    folder: folderPath,
    size: Math.round(mb * 1_000_000),
    verdict: {
      label,
      p_paper: byId ? 0.95 : p,
      confidence: byId ? 0.95 : 0.8,
      decided_by: byId ? "identifier" : "name",
      supplementary,
    } satisfies IcloudVerdict,
    resolved: MOCK_RESOLVED[name] ?? null,
    selected_default: label === "paper",
  };
});
let icloudLeft = [...ICLOUD_FILES];
let icloudBusy = false;
let icloudCancel = false;

function icloudListing() {
  const items = [...icloudLeft].sort((a, b) => a.folder.localeCompare(b.folder) || a.path.localeCompare(b.path));
  return { items, total_bytes: items.reduce((n, i) => n + i.size, 0) };
}

async function runIcloud(paths: string[]) {
  icloudBusy = true;
  icloudCancel = false;
  const picked = icloudLeft.filter((i) => paths.includes(i.path));
  const bytesTotal = picked.reduce((n, i) => n + i.size, 0);
  let bytesDone = 0;
  const done: typeof picked = [];
  const ev = (stage: string, d: number, t: number, current: string | null) =>
    emit("icloud-progress", { done: d, total: t, bytes_done: bytesDone, bytes_total: bytesTotal, current, stage });
  ev("download", 0, picked.length, null);
  for (const it of picked) {
    const name = it.path.slice(it.path.lastIndexOf("/") + 1);
    const steps = 4;
    for (let k = 1; k <= steps; k++) {
      if (icloudCancel) break;
      await wait(120);
      ev("download", done.length, picked.length, name);
      bytesDone += it.size / steps;
    }
    if (icloudCancel) break;
    done.push(it);
    bytesDone = done.reduce((n, i) => n + i.size, 0);
    ev("download", done.length, picked.length, name);
  }
  if (!icloudCancel) {
    for (const stage of ["hash", "inspect", "metadata", "copy", "index"]) {
      for (let k = 0; k <= 4; k++) {
        ev(stage, Math.round((k / 4) * done.length), done.length, null);
        await wait(90);
      }
    }
  }
  icloudLeft = icloudLeft.filter((i) => !done.includes(i));
  const papers = done.filter((i) => i.verdict.label === "paper").length;
  icloudBusy = false;
  emit("icloud-finished", {
    requested: paths.length,
    downloaded: done.length,
    papers,
    copied: papers,
    already_in_library: 0,
    cancelled: icloudCancel,
    library_root: "~/Papers",
    failures: params.has("icloudfail")
      ? [{ path: done[0]?.path ?? "/x.pdf", error: "download did not finish within 900 s" }]
      : [],
  });
  emit("library-changed", null);
}

// ── Events ──

type Handler = (p: unknown) => void;
const handlers = new Map<string, Set<Handler>>();
function emit(event: string, payload: unknown) {
  handlers.get(event)?.forEach((h) => h(payload));
}
export function mockListen(event: string, h: Handler): () => void {
  if (!handlers.has(event)) handlers.set(event, new Set());
  handlers.get(event)!.add(h);
  return () => handlers.get(event)?.delete(h);
}

// ── Commands ──

const summary = (w: WorkDetail): WorkSummary => ({
  id: w.id, title: w.title, first_author: w.first_author, author_count: w.author_count, year: w.year, venue: w.venue,
  doi: w.doi, has_abstract: w.has_abstract, added_at: w.added_at, file_count: w.file_count,
  work_type: w.work_type, publisher: w.publisher,
});
const BOOK_TYPES = ["book", "monograph", "edited-book", "reference-book", "book-chapter"];

const page = <T,>(all: T[], offset: number, limit: number): Page<T> => ({ total: all.length, items: all.slice(offset, offset + limit) });
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

const esc = (s: string) => s.replace(/[&<>"']/g, (c) => `&#${c.charCodeAt(0)};`);
function highlight(text: string, terms: string[], window: number | null): string | null {
  const lower = text.toLowerCase();
  const hits = terms.map((t) => lower.indexOf(t)).filter((i) => i >= 0);
  if (!hits.length) return null;
  let start = 0;
  let end = text.length;
  if (window !== null) {
    start = Math.max(0, Math.min(...hits) - 50);
    end = Math.min(text.length, start + window);
  }
  let out = "";
  let i = start;
  while (i < end) {
    const t = terms.find((t) => lower.startsWith(t, i));
    if (t) {
      out += `<mark>${esc(text.slice(i, i + t.length))}</mark>`;
      i += t.length;
    } else {
      out += esc(text[i]);
      i++;
    }
  }
  return (start > 0 ? "…" : "") + out + (end < text.length ? "…" : "");
}

function search(text: string): SearchHit[] {
  const terms = text.toLowerCase().split(/\s+/).filter(Boolean);
  const hits: SearchHit[] = [];
  for (const w of works) {
    const hay = [w.title, w.authors.map((a) => a.display).join(" "), w.venue ?? "", w.abstract_text ?? "", w.doi ?? ""].join("\n").toLowerCase();
    if (!terms.every((t) => hay.includes(t))) continue;
    const inTitle = terms.filter((t) => w.title.toLowerCase().includes(t)).length;
    hits.push({
      work: summary(w),
      score: inTitle * 3 + 1,
      title_snippet: highlight(w.title, terms, null),
      body_snippet: w.abstract_text ? highlight(w.abstract_text, terms, 160) : null,
    });
  }
  return hits.sort((a, b) => b.score - a.score);
}

function sorted(sort: SortKey): WorkDetail[] {
  const list = [...works];
  if (sort === "year_desc") list.sort((a, b) => (b.year ?? -1) - (a.year ?? -1) || b.added_at - a.added_at);
  else if (sort === "title_asc") list.sort((a, b) => a.title.localeCompare(b.title, "zh-Hans-CN"));
  else list.sort((a, b) => b.added_at - a.added_at);
  return list;
}

function stats(): LibraryStats {
  const scanned = lastScan !== null;
  return {
    papers: works.length,
    books: works.filter((w) => BOOK_TYPES.includes(w.work_type ?? "")).length,
    organize_pending: scanned ? organizePlan().items.length : 0,
    unresolved: scanned ? UNRESOLVED.length : 0,
    pdfs_seen: scanned ? works.length + UNRESOLVED.length + 7 : 0,
    dataless_skipped: scanned ? icloudLeft.length : 0,
    duplicate_groups: scanned ? DUPS.length : 0,
    wasted_bytes: scanned ? DUPS.reduce((n, g) => n + g.size * (g.paths.length - 1), 0) : 0,
    last_scan_at: lastScan,
    running,
    activity: null,
    blocked_folders: [],
  };
}

async function runScan() {
  running = true;
  cancelled = false;
  const total = 2214;
  const stages: [Progress["stage"], number][] = [["discover", 0], ["hash", total], ["inspect", total], ["metadata", total], ["classify", total], ["index", total]];
  for (const [stage, n] of stages) {
    const steps = stage === "metadata" ? 40 : 14;
    for (let k = 0; k <= steps; k++) {
      if (cancelled) {
        running = false;
        emit("pipeline-progress", { stage: "error", done: 0, total: 0, message: "已取消" } satisfies Progress);
        return;
      }
      const done = stage === "discover" ? Math.round((k / steps) * total) : Math.round((k / steps) * n);
      emit("pipeline-progress", { stage, done, total: n, message: stage === "discover" ? `${HOME}/Downloads` : null } satisfies Progress);
      if (stage === "metadata" && k === Math.round(steps / 2) && empty) {
        empty = false;
        works = build().slice(0, 14);
        emit("library-changed", null);
      }
      await wait(110);
    }
  }
  if (works.length < SEEDS.length * REPEAT) works = build();
  lastScan = Date.now();
  running = false;
  emit("library-changed", null);
  emit("pipeline-progress", { stage: "done", done: total, total, message: null } satisfies Progress);
}

const ONBOARDING: OnboardingState = {
  completed: true,
  roles: { agent: { provider_id: "deepseek", model: "deepseek-v4.1-flash" }, bulk: null, local: null },
  library_root: LIB,
  scan_roots: [HOME],
  inbox_mode: "confirm",
  inbox_check_interval_minutes: 30,
  providers_with_saved_key: ["deepseek"],
  home_dir: HOME,
};

type Args = Record<string, unknown>;
const num = (a: Args, k: string) => Number(a[k] ?? 0);

/** A made-up figure for the preview: a plot, bars or a micrograph-like blob field, tinted by the paper and its number. */
function mockFigure(sha: string, n: number, small: boolean): string {
  const hue = (parseInt(sha.slice(0, 6), 16) * 37 + n * 61) % 360;
  const [w, h] = n % 2 ? [640, 400] : [640, 480];
  const kind = n % 3;
  const body =
    kind === 0
      ? `<path d="M40 ${h - 50} L${w - 30} ${h - 50} M40 ${h - 50} L40 30" stroke="#444" stroke-width="3" fill="none"/><polyline points="40,${h - 80} 160,${h - 160} 280,${h - 130} 400,${h - 260} 520,${h - 230} 610,${h - 330}" stroke="hsl(${hue} 70% 40%)" stroke-width="6" fill="none"/>`
      : kind === 1
        ? [0, 1, 2, 3, 4].map((i) => `<rect x="${70 + i * 105}" y="${h - 60 - (60 + ((i * 53 + n * 29) % 200))}" width="72" height="${60 + ((i * 53 + n * 29) % 200)}" fill="hsl(${hue + i * 12} 65% 50%)"/>`).join("")
        : [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11].map((i) => `<circle cx="${60 + ((i * 97) % 520)}" cy="${50 + ((i * 61 + n * 17) % (h - 100))}" r="${22 + ((i * 13) % 30)}" fill="hsl(${hue} 30% ${35 + ((i * 7) % 40)}%)"/>`).join("");
  const bg = kind === 2 ? "#1d2227" : "#fafafa";
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${small ? w / 2 : w}" height="${small ? h / 2 : h}" viewBox="0 0 ${w} ${h}"><rect width="${w}" height="${h}" fill="${bg}"/>${body}</svg>`;
  return `data:image/svg+xml;utf8,${encodeURIComponent(svg)}`;
}

let webCacheBytes = 131_000_000;
let customProviders: CustomProvider[] = [];

export async function mockInvoke(cmd: string, a: Args): Promise<unknown> {
  await wait(cmd === "search_works" ? 60 : 25);
  switch (cmd) {
    case "get_onboarding_state": return ONBOARDING;
    case "list_providers": return [{ id: "deepseek", name: "DeepSeek", key_hint: "sk-", requires_key: true, custom: false }, ...customProviders.map((c) => ({ id: c.id, name: c.name, key_hint: null, requires_key: c.requires_key, custom: true }))];
    case "list_custom_providers": return customProviders;
    case "save_custom_provider": {
      const p = a.provider as CustomProvider & { api_key: string | null };
      const row: CustomProvider = { id: p.id ?? `custom-${(customProviders.length + 1).toString(16).padStart(8, "0")}`, name: p.name, base_url: p.base_url.replace(/\/+$/, ""), requires_key: p.requires_key, image_input: p.image_input, models: p.models, has_key: !!p.api_key || !!customProviders.find((c) => c.id === p.id)?.has_key };
      customProviders = [...customProviders.filter((c) => c.id !== row.id), row];
      return row;
    }
    case "delete_custom_provider": customProviders = customProviders.filter((c) => c.id !== a.id); return null;
    case "fetch_custom_models": return [{ id: "gw-chat", context_window: 128_000 }, { id: "gw-vision", context_window: null }];
    case "probe_custom_provider": return { ok: true, latency_ms: 320, error: null };
    case "list_models": return [{ id: "deepseek-v4.1-flash", context_window: 1_000_000 }];
    case "library_stats": return stats();
    case "storage_usage": return [
      { id: "models", bytes: 1_300_000_000 },
      { id: "web-cache", bytes: webCacheBytes },
      { id: "parsed", bytes: 46_000_000 },
      { id: "figures", bytes: 3_400_000 },
      { id: "index", bytes: 10_000_000 },
      { id: "db", bytes: 51_000_000 },
      { id: "backups", bytes: 196_000_000 },
    ];
    case "figure_overview":
      return works.flatMap((w) => {
        const count = [0, 6, 3, 1, 5, 0, 4][w.id % 7];
        if (!count || !w.files[0]) return [];
        const figures = Array.from({ length: count }, (_, k) => ({ n: k + 1, page: 2 + k, w: 640, h: (k + 1) % 2 ? 400 : 480, sw: 320, sh: (k + 1) % 2 ? 200 : 240 }));
        return [{ work_id: w.id, sha256: w.files[0].sha256, figures }];
      });
    case "figure_image": return mockFigure(String(a.sha256), num(a, "n"), a.small === true);
    case "extract_figures": return null;
    case "clear_web_cache": { const bytes = webCacheBytes; webCacheBytes = 0; return { entries: bytes ? 12 : 0, bytes }; }
    case "start_scan": if (!running) void runScan(); return;
    case "cancel_scan": cancelled = true; return;
    case "list_works": {
      const all = sorted((a.sort as SortKey) ?? "added_desc").filter((w) => !a.books_only || BOOK_TYPES.includes(w.work_type ?? ""));
      return page(all.map(summary), num(a, "offset"), num(a, "limit"));
    }
    case "work_fields":
      return works.flatMap((w) => {
        const f = FIELD_BY_SEED[(w.id - 1) % FIELD_BY_SEED.length];
        return f ? [{ work_id: w.id, discipline: f.discipline, subfield: f.subfield }] : [];
      });
    case "search_works": return page(search(String(a.text ?? "")), num(a, "offset"), num(a, "limit"));
    case "organize_plan": return organizePlan();
    case "organize_recent": return organized.filter((m) => m.at > 0);
    case "organize_apply": {
      const plan = organizePlan();
      const done: OrganizedMove[] = [];
      for (const p of a.paths as string[]) {
        const it = plan.items.find((i) => i.path === p);
        if (!it) continue;
        const m: OrganizedMove = { move_id: moveSeq++, kind: it.action, from_path: p, to_path: it.to_path ?? `${HOME}/.Trash/${it.file_name}`, at: Date.now() };
        organized.unshift(m);
        done.push(m);
      }
      return { done, failed: [] };
    }
    case "set_organize_settings":
      ONBOARDING.inbox_mode = a.mode as typeof ONBOARDING.inbox_mode;
      ONBOARDING.inbox_check_interval_minutes = num(a, "interval_minutes");
      return;
    case "organize_set_folder":
      folderChoices[String(a.path)] = (a.choice as FolderChoice | null) ?? null;
      return;
    case "organize_undo":
      organized = organized.filter((m) => m.move_id !== num(a, "move_id"));
      return "";
    case "graph_topics":
      return [
        { id: 1, name: "原位冷冻断层成像方法", description: "cryo-ET 数据采集、重构与亚断层平均", size: 12 },
        { id: 2, name: "蛋白质结构预测", description: "AlphaFold 及其后续", size: 5 },
        { id: 3, name: "冷冻电镜数据处理", description: "cryoSPARC、Warp、M 等软件", size: 7 },
      ];
    case "graph_topic":
    case "graph_neighborhood": {
      const ns = works.slice(0, 14);
      const centre = cmd === "graph_neighborhood" ? num(a, "id") : null;
      const nodes = ns.map((w, i) => ({ work: summary(w), topic_id: (i % 3) + 1, depth: w.id === centre ? 0 : 1 }));
      const edges = ns.flatMap((w, i) => (i > 0 ? [{ src: w.id, dst: ns[Math.floor(i / 2)].id, kind: i % 3 ? "cites" : "similar", weight: 0.9 }] : []));
      return { nodes, edges };
    }
    case "work_graph":
      return {
        cites: works.slice(1, 4).map(summary),
        cited_by: works.slice(5, 7).map(summary),
        concepts: [{ id: 1, name: "cryo-electron tomography", kind: "technique", works: 40 }, { id: 2, name: "subtomogram averaging", kind: "method", works: 18 }],
        topic: { id: 1, name: "原位冷冻断层成像方法", description: null, size: 12 },
        card: { question: "如何在细胞内原位解析蛋白结构", approach: "冷冻断层成像加亚断层平均", materials: "哺乳动物细胞", findings: ["得到亚纳米分辨率结构", "揭示新的组装方式"] },
      };
    case "graph_concepts":
      return [{ id: 1, name: "cryo-electron tomography", kind: "technique", works: 40 }, { id: 2, name: "subtomogram averaging", kind: "method", works: 18 }];
    case "concept_works":
      return works.slice(0, 6).map(summary);
    case "similar_works":
      return works.filter((w) => w.id !== num(a, "id")).slice(0, 3).map((w, i) => ({ work: summary(w), why: i === 0 ? "标题几乎相同，可能是同一篇的另一个版本" : "", page: null }));
    case "find_by_image":
    case "find_by_image_file":
      await wait(700);
      return works.slice(2, 5).map((w, i) => ({ work: summary(w), why: "", page: i + 2 }));
    case "pick_image":
      return `${HOME}/Desktop/figure.png`;
    case "find_quick": {
      await wait(500);
      return works.slice(0, 4).map((w, i) => ({ work: summary(w), why: "", page: i === 0 ? 2 : null }));
    }
    case "find_papers": {
      // The real one asks the bulk model; here: any word of the sentence, a canned reason.
      await wait(1200);
      const words = String(a.text ?? "").toLowerCase().split(/[\s，。、]+/).filter((t) => t.length > 1);
      const items = works
        .filter((w) => words.some((t) => [w.title, w.abstract_text ?? ""].join(" ").toLowerCase().includes(t)))
        .slice(0, num(a, "limit"))
        .map((w, i) => ({ work: summary(w), why: "（模拟）标题或摘要里有你说的词", page: i === 0 ? 3 : null }));
      return { items, queries: words.slice(0, 4), candidates: works.length };
    }
    case "get_work": {
      const w = works.find((w) => w.id === num(a, "id"));
      if (!w) throw "找不到这篇论文";
      return w;
    }
    case "list_unresolved": return unresolvedPage((a.group as UnresolvedGroup | null) ?? null, num(a, "offset"), num(a, "limit"));
    case "set_file_verdict": {
      const sha = String(a.sha256);
      const verdict = String(a.verdict);
      if (verdict !== "paper" && verdict !== "book" && verdict !== "not_paper") throw "只能标成论文、书，或不是论文";
      const u = knownFiles.get(sha);
      if (!u) throw "没有这个文件";
      if (adopted.has(sha)) throw "这篇已经在论文库里";
      u.user_verdict = verdict;
      if (verdict === "not_paper") {
        const idx = UNRESOLVED.findIndex((x) => x.sha256 === sha);
        if (idx >= 0) UNRESOLVED.splice(idx, 1);
        emit("library-changed", null);
        return verdictBody(u, false);
      }
      u.extract_outcome = null;
      u.extract_reason = null;
      if (u.meta_state === "unresolved" || u.meta_state === "failed") u.meta_state = "pending";
      if (!UNRESOLVED.some((x) => x.sha256 === sha)) UNRESOLVED.push(u);
      emit("library-changed", null);
      void finishVerdict(sha, verdict);
      return verdictBody(u, true);
    }
    case "clear_file_verdict": {
      const sha = String(a.sha256);
      const u = knownFiles.get(sha);
      if (!u) throw "没有这个文件";
      u.user_verdict = null;
      if (!adopted.has(sha) && !UNRESOLVED.some((x) => x.sha256 === sha)) UNRESOLVED.push(u);
      emit("library-changed", null);
      return verdictBody(u, false);
    }
    case "file_state": {
      const u = knownFiles.get(String(a.sha256));
      if (!u) throw "没有这个文件";
      return verdictBody(u, false);
    }
    case "list_duplicates": return lastScan ? DUPS : [];
    case "list_icloud_pdfs": return icloudListing();
    case "download_icloud":
      if (icloudBusy) throw "a scan or download is already running";
      void runIcloud(a.paths as string[]);
      return;
    case "cancel_icloud": icloudCancel = true; return;
    case "open_path":
    case "reveal_path":
      console.info(`[mock] ${cmd}`, a.path);
      return;
    case "agent_cancel":
      mockAgentCancel = true;
      return;
    case "agent_reset":
      return;
    case "agent_sessions":
      return [{ id: "12", title: "李雪明那篇二次电子的文章", at: Date.now() - 3_600_000 }, { id: "11", title: "比较这几篇的实验设置", at: Date.now() - 2 * DAY, backend: "codex" }];
    case "agent_history":
      return [{ q: "李雪明那篇二次电子的文章", items: [{ type: "tool", id: "c1", name: "semantic_search", args: { query: "二次电子 李雪明" } }, { type: "text", text: "找到两篇。" }] }];
    case "agent_image":
      return "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7";
    case "agent_delete":
      return;
    case "agent_backends":
      return [{ id: "codex", available: true, installed: false }, { id: "grok", available: false, installed: false }];
    case "agent_install":
    case "agent_uninstall":
      await wait(400);
      return;
    case "set_work_field":
    case "dismiss_work":
      return;
    case "field_choices":
      return [["生物学", ["冷冻电子断层扫描", "结构生物学"]], ["计算机科学", ["深度学习"]], ["其他", []]];
    case "ui_state_get":
      return JSON.parse(localStorage.getItem("mock.ui") ?? "{}");
    case "ui_state_set":
      localStorage.setItem("mock.ui", JSON.stringify(a.state));
      return;
    case "browser_open":
    case "browser_place":
    case "browser_action":
    case "browser_close":
      return;
    case "open_url":
      window.open(String(a.url), "_blank");
      return;
    default:
      throw `模拟后端没有实现 ${cmd}`;
  }
}

export async function mockChat(prompt: string, onMsg: (m: ChatMsg) => void) {
  const reply = `（模拟回答）你问的是「${prompt.slice(0, 40)}」。在应用里这里会是所选模型的流式回答。`;
  for (const ch of reply) {
    onMsg({ kind: "text", text: ch });
    await wait(12);
  }
  onMsg({ kind: "done", tokens_in: 42, tokens_out: reply.length });
}

let mockAgentCancel = false;

/** A scripted agent turn: one search, one page read, an answer with a citation. */
export async function mockAgent(sessionId: string | null, text: string, ctx: AgentContext, onEvent: (e: AgentEvent) => void) {
  mockAgentCancel = false;
  const id = ctx.paper?.paper_id ?? ctx.selected_paper_id ?? 1;
  const page = ctx.paper?.page ?? 1;
  onEvent({ kind: "step", n: 1 });
  for (const ch of "先查一下论文库。") {
    onEvent({ kind: "reasoning", text: ch });
    await wait(15);
  }
  onEvent({ kind: "tool_start", id: "t1", name: "search_library", args: { query: text.slice(0, 20) } });
  await wait(300);
  onEvent({ kind: "tool_end", id: "t1", ok: true, summary: "找到 3 篇" });
  onEvent({ kind: "tool_start", id: "t2", name: "read_pages", args: { paper_id: id, from: page, to: page } });
  await wait(300);
  onEvent({ kind: "tool_end", id: "t2", ok: true, summary: `读了第 ${page} 页` });
  onEvent({ kind: "step", n: 2 });
  const reply = `（模拟回答）这是对「${text.slice(0, 30)}」的回答，依据见 [[paper:${id}#p${page}]]。`;
  for (const ch of reply) {
    if (mockAgentCancel) break;
    onEvent({ kind: "text", text: ch });
    await wait(12);
  }
  onEvent({ kind: "done", steps: 2, tokens_in: 1200, tokens_out: reply.length, cancelled: mockAgentCancel });
  return sessionId ?? "mock-session";
}
