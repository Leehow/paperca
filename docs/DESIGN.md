# Paperca 设计文档

> 版本 v0.1 · 2026-10-27 · 状态：决定已定（第 17 节），进入 M0

本地优先的个人论文知识库：自动发现电脑里的论文、按内容去重、把下载文件夹里的论文收进论文库、抽取元数据并建索引，支持「关键词 + Agent」检索、单篇/多篇分析和知识图谱。

---

## 1. 目标与约束

以单机论文库为主，原地索引已有文件，按需使用 OCR 和深度解析。下载目录可能混有非论文文件，分类不确定的文件交给用户确认。大文件和模型下载需要事先显示大小并征求确认。

---

## 2. 设计原则

1. **PDF 是事实来源，其余皆可重建。** 数据库存元数据和你的编辑；全文索引、向量、解析缓存都能从 PDF + 数据库重建。数据库每天备份一份到论文库里。
2. **批量走流水线，交互走 Agent。** 2000 篇的元数据抽取、分类、建索引是确定的流水线：每步可恢复、可重试、记录来源和置信度。Agent 只处理流水线搞不定的疑难件和你的交互式提问——让 Agent 自由发挥去跑 2000 篇既贵又慢、结果不可预测，还会吃光订阅额度。
3. **语义判断走 LLM 或问你。** 是不是论文、文献类型、两个文件是不是同一篇、概念归并、论文间关系——一律 LLM 结构化输出 + 低置信度交给你确认，你的确认会作为后续判断的示例。规则只用于确定性的格式问题：DOI/arXiv 号的格式、文件哈希、下载临时文件后缀。
4. **文件操作可撤销，永不自动删除。** 每次移动先写日志，可一键撤销；去重只提示不删；删除只进废纸篓，且必须你点。
5. **只搬下载文件夹，别处原地索引。** `~/Downloads`（以及你另外指定的「收件箱目录」）里的论文会被搬进论文库；已有研究目录、Zotero storage、iCloud、项目目录里的 PDF 原地索引，不动它们。
6. **计算分层，按需升级。** 文本层提取（毫秒/页）→ 轻量 OCR（秒/页）→ VLM 深解析（分钟/篇）。绝大多数论文自带文本层，只有扫描件和你要深度分析的论文才用 VLM。
7. **本地推理用 Mac 原生的高效运行时，不用 Ollama 和 Docker。** 本地模型走 llama.cpp（Metal）或 MLX：要么作为应用管理的 sidecar 按需启停，要么进程内调用；不依赖 Ollama 守护进程，不跑 Docker 容器。
8. **本地优先，云端最小化。** 发给云端 LLM 的只有完成任务必需的文本，每次调用记账（用途、token、供应商），可切到「仅本地」模式。

---

## 3. 总体架构

```
┌──────────────────────────── React 前端 ────────────────────────────┐
│ 论文列表 · 详情 · 收件箱 · 重复项 · 图谱 · Agent 对话 · 任务 · 设置 │
└──────────────▲──────── Tauri IPC：command / event / channel ───────┘
               │
┌──────────────┴──────── app（src-tauri，薄壳：命令、托盘、自启动）───────────┐
│                                                                            │
│   scan ──► jobs（持久队列 + 资源池） ──► pdf ──► meta ──► index ──► graph   │
│    │                 ▲                    │        │        ▲        ▲      │
│   organize ──────────┘                    └──── llm（供应商适配）─────┘      │
│                                                    ▲                       │
│                                                  agent（ReAct + 工具）      │
│                                                                            │
│                      store（SQLite + 迁移 + 仓储）                          │
└────────────────────────────────────────────────────────────────────────────┘
外部：Crossref / OpenAlex / arXiv / bioRxiv（元数据）· LLM 供应商 · 本地 OCR · 局域网 OCR 服务 网关
```

后台常驻：关掉窗口后应用留在菜单栏，开机自启（可关），这样「定期检查下载文件夹」不依赖你打开窗口。

---

## 4. 代码组织（Cargo workspace）

按职责分 crate，每个 crate 围绕一个概念；`store` 是唯一写 SQL 的地方。

```
paperca/
  Cargo.toml                # workspace
  crates/
    store/      SQLite schema、迁移、各实体仓储；对外只暴露类型化接口
    scan/       发现 PDF（Spotlight / 目录遍历）、哈希、文件监听、移动检测
    organize/   下载文件夹 → 论文库：就绪判断、命名、带日志的移动、撤销
    pdf/        文本层提取、页面渲染、质量判定、OCR 后端 trait 与各后端（见第 7 节）
    meta/       标识符提取、外部元数据查询、LLM 抽取、字段合并与来源记录
    index/      tantivy 全文索引、向量嵌入、混合检索
    graph/      引用/相似/概念边、概念归并、社区发现
    llm/        供应商注册表、协议适配（OpenAI 兼容 / Anthropic 兼容）、流式、用量记账
    agent/      ReAct 循环、工具定义、会话（见第 10 节、docs/m4-agent.md）
    chooser/    本地类 Jev 判别器：封闭集问题 → 校准后的概率分布（见 6.3.1）
    jobs/       持久任务队列、调度、资源池、限速
    cli/        无界面命令行（paperca scan/search/parse/agent），调试和测试用
    remote/     远程使用：经中继（PipiUI Host API v2）把这台 Mac 的库给配对过的浏览器用（见 docs/remote.md）
  src-tauri/    Tauri 应用：command、event、托盘、权限配置
  ui/           React + Vite 前端
  docs/
```

依赖方向（只能向下）：

```
app, cli
  └─ jobs ─┬─ scan, organize
           ├─ pdf
           ├─ meta ── llm
           ├─ index
           └─ graph ── llm
agent ── llm, 以及通过 Tool trait 调 index / graph / store
以上全部 ── store
```

`pdf` 不依赖 `store`，是纯函数式的「PDF 进、结构化文本出」，方便单独测试和替换后端。

### 4.1 技术栈（版本截至 2026-10）

| 层 | 选型 | 说明 |
|---|---|---|
| 应用壳 | Tauri 2.12.3 | 本机 tauri-cli 是 2.11.2，开工前升级 |
| Tauri 插件 | opener 2.7（打开 PDF）、dialog 2.8、autostart 2.7、single-instance 2.5、notification 2.6、updater 2.13 | 不用 plugin-sql（底层 sqlx，和 rusqlite 抢 `libsqlite3-sys`）；不用 stronghold（存一个 key 要主密码，太重） |
| 数据库 | rusqlite 0.41（内置 SQLite 3.54）+ sqlite-vec 0.1.9 | 一个文件装下元数据和向量；LanceDB 会拉进 arrow + datafusion，这个规模用不上 |
| 全文检索 | tantivy 0.27 + tantivy-jieba 0.21 | lindera-tantivy 还没跟上 0.27 |
| PDF | pdf-inspector 1.25（fork，见 7.2）+ pdfium | |
| OCR | `objc2-vision`（Apple Vision）、`oar-ocr`（PP-OCRv6） | |
| 深解析 | 本机 MinerU 4 服务 / 局域网 OCR 服务 网关 | 以后可换 `oar-ocr-vl`（纯 Rust） |
| 本地推理 | llama.cpp `llama-server`（Metal）sidecar，按需启停；训练用 mlx-lm | 判别器、嵌入、本地 LLM 共用；不用 Ollama、Docker |
| 嵌入 | Qwen3-Embedding-0.6B GGUF，经 llama-server `--embedding` | 见 8.2 |
| 图算法 | petgraph 0.8 | |
| 文件监听 | notify 8.2 | macOS 上走 FSEvents |
| LLM 传输 | 手写 reqwest + SSE 解析 | 三家在推理内容回传、keep-alive、协议上各有怪癖，自己掌握 wire 层更稳；genai 0.7 作备选 |
| 密钥 | `.env` 文件（权限 600） | `~/Library/Application Support/paperca/.env`，不用钥匙串：未签名的开发版每次重新编译都会再弹授权 |
| 前端 | React 19.3 + Vite 8 + TanStack Table / Virtual | |
| PDF 阅读器 | pdfjs-dist 6.3.289 | 应用内阅读器：缩略图、缩放、可选中文字、跳页；`pdf_viewer.css` 在构建时嵌套到 `.pdf-scroll` 下，避免和应用的类名冲突 |
| 图谱可视化 | sigma 4 + @react-sigma/core 6 | WebGL，2000 节点轻松 |

---

## 5. 数据模型

### 5.1 三层身份：文件 → 内容 → 作品

去重的关键是分清三件事：

| 层 | 含义 | 判定 | 例子 |
|---|---|---|---|
| **File** | 磁盘上的一个路径 | 路径 | `~/Downloads/nature05994.pdf` |
| **Blob** | 一份具体的 PDF 内容 | SHA-256 | 同一个文件在 Downloads 和 research 各一份 → 同一个 Blob |
| **Work** | 一篇论文（学术作品） | DOI / arXiv 号 / LLM 确认 | bioRxiv v1、v2、正式发表版、你批注过的版本 → 同一个 Work 的不同版本 |

哈希去重解决 File→Blob（完全相同）；Work 合并解决「内容不同但是同一篇」。

哈希选 SHA-256：M1 有硬件加速，速度够用，而且和 MinerU 的解析缓存键一致，可以直接复用它已经解析过的结果。

### 5.2 表结构（摘要）

```sql
-- 文件与内容
files(id, path UNIQUE, blob_sha, size, mtime, dev, inode,
      role,            -- managed（在论文库里）| linked（原地索引）| inbox
      state,           -- present | missing | moved_away
      where_from,      -- kMDItemWhereFroms
      first_seen, last_seen)
blobs(sha256 PK, size, page_count, text_layer_quality, pdf_info_json,
      doc_type, doc_type_conf, doc_type_source,   -- 分类结果：llm | identifier | user
      work_id, version_label)                     -- preprint_v1 / published / annotated …

-- 作品与元数据
works(id, title, abstract, year, date, venue, volume, issue, pages, language, type,
      doi, arxiv_id, pmid, pmcid, openalex_id, s2_id, oa_url,
      primary_blob_sha, cited_by_count, created_at, updated_at)
authors(id, display_name, family, given, orcid, openalex_id)
work_authors(work_id, author_id, position, affiliation)
field_provenance(work_id, field, value_json, source, confidence, locked, at)
  -- source: crossref | openalex | arxiv | biorxiv | pdf_xmp | llm | zotero | user
  --         | openalex_title | crossref_title（无标识符、按标题查到的记录，见 6.5.1）
  -- locked = 你手动改过，任何自动流程都不再覆盖

-- 组织
collections(id, name, parent_id, kind)       -- kind: manual | smart（保存的查询）| topic（图谱聚类）
collection_items(collection_id, work_id)
tags(id, name, color) ; work_tags(work_id, tag_id, source)
notes(id, work_id, page, body_md, created_at)

-- 解析与检索
parses(blob_sha, tier, backend, model, status, out_path, pages_done, error, at)
chunks(id, blob_sha, page_from, page_to, section, text, token_count)
chunk_vec   -- 向量表（见 8.2），rowid = chunks.id
work_vec    -- 作品级向量（标题+摘要）

-- 图谱
paper_cards(work_id, model, prompt_version, card_json, at)   -- 每篇论文的结构化摘要卡（见 9.2）
concepts(id, name, kind, canonical_id, embedding)
work_concepts(work_id, concept_id, weight, evidence)
refs(work_id, idx, raw, doi, matched_work_id, match_source)
edges(src_work, dst_work, type, weight, evidence_json, source, at)
  -- type: cites | similar | same_question | extends | uses_method_of | compares | contradicts
  -- source: openalex | parsed_refs | embedding | llm | user

-- 运行
jobs(id, kind, key UNIQUE, state, priority, resource, attempts, not_before, payload, error, at)
moves(id, sha256, from_path, to_path, phase, at, undone_at)   -- 移动日志，两阶段写
decisions(sha256, kind, value, at)      -- 你对某文件的判定（不是论文 / 不要搬 …），永不重复问
llm_calls(id, provider, model, purpose, tokens_in, tokens_out, latency_ms, ok, at)
agent_sessions(id, title, scope_json, at) ; agent_messages(id, session_id, role, content_json, at)
```

### 5.3 存储位置

```
~/Library/Application Support/paperca/
  paperca.db              SQLite（WAL），含向量表
  tantivy/                全文索引（可重建）
  parsed/<sha256>/        解析结果：pages.jsonl、paper.md（图不在这里）
  figures/<sha256>/       打开过的论文的配图缩略图（§7.5）：<n>.jpg、<n>.s.jpg、index.json；随论文长期保存，只清孤儿
  logs/

<论文库>/                 你选的目录，默认 ~/Papers
  2024/Vaswani2017-Attention-Is-All-You-Need.pdf
  2026/…
  _no-year/…
  .paperca/backup/paperca-YYYY-MM-DD.db   每日备份，保留 14 份
```

论文库按年份分目录，不按主题分：主题会随你的研究变，文件不该跟着搬来搬去；主题是虚拟的（集合、标签、图谱聚类）。

---

## 6. 流水线

每个 PDF 按下面的阶段推进，每个阶段是一个幂等任务（任务键如 `hash:/path`、`parse:<sha>:text`），崩溃或退出后从断点继续。

```
discovered → hashed → classified ─(不是论文)→ 记住，停
                          │
                          ▼(论文 / 不确定→收件箱等你)
                    text_extracted → identified → metadata_resolved
                          → indexed(全文) → embedded → graph_linked
                          → [按需] deep_parsed → paper_card
```

现在实现的阶段（`pipeline-progress` 的 `stage`，按顺序）：discover → hash → inspect → **ocr** → metadata → classify → extract → index。`ocr` 在 `inspect` 之后、`metadata` 之前：扫描件先识别出前两页的字，标识符、元数据查询、「是不是论文」和 LLM 抽取才有东西可看（见 7.3）。

### 6.1 发现

- **首次扫描**：用 Spotlight 查询 `kMDItemContentType == "com.adobe.pdf"`，限定在扫描根目录内（默认 `~`）。实测 2200 个结果秒出。Spotlight 不可用或外接盘未索引时退回 `walkdir` 遍历。
- **默认排除**：`~/Library`、`*.app`、`.Trash`、`node_modules`、`.git`、`target`、`build`/`dist`、测试与日志临时目录（`pytest-temp`、`pytest-of-*`、`/tmp`、`logs/`、`.cache`）、应用自己的缓存目录；设置里可加可减。这些是路径规则，不是语义判断。
- **按目录询问**：首次扫描后按目录聚合，每个目录抽几份让 LLM 判断，然后问你整目录要不要：「`Documents/TRPG` 下 831 个文件看起来是游戏规则书和模组，不是论文——整个目录排除吗？」一次点击省掉几百次逐个判断，也省钱。
- **增量**：对扫描根目录挂 FSEvents 监听（`notify` crate，防抖 2 s）+ 定期对账（默认启动时和每 6 小时，比对 path/size/mtime）。
- **移动检测**：新路径的 (dev, inode) 或 SHA-256 和某个已失踪文件相同 → 视为移动，更新路径，元数据和笔记都不丢。

### 6.2 哈希与完全重复

- 流式 SHA-256，2–4 并发（瓶颈在磁盘）。size + mtime + inode 都没变就不重算。
- **先做大小分桶**：大小独一无二的文件不可能和别人重复，先只读前 64 KB 算个快速指纹占位，完整哈希放低优先级后台补。
- **不碰 iCloud 占位文件**：`stat` 的 `st_flags` 带 `SF_DATALESS` 的文件是 iCloud 已移出本机的占位符，读它会触发从网上下载。这类文件只记 Spotlight 元数据，等它被你打开、下回本机后再处理（本次实测没有这类文件，但「iCloud 云盘 – 优化 Mac 存储空间」一开就会有）。
- 同一 SHA-256 的多个 File 指向同一个 Blob，在「重复项」里列出：「完全相同 3 份，多占 12 MB」，你选保留哪份，其余进废纸篓。

### 6.3 是不是论文

输入：页数、前两页文本、PDF Info/XMP、下载来源 URL、文件名、所在目录。

1. **标识符证据（确定性）**：在文本、XMP、下载 URL 里找 DOI / arXiv 号 / PMID / PMCID → 去 Crossref / OpenAlex / arXiv 查 → 查到的标题和第一页文本模糊匹配上 → 判为论文，高置信度，不调 LLM。这一步覆盖大部分正式发表的论文和预印本。
2. **LLM 分类**：没有标识符的交给 LLM，结构化输出：
   ```json
   {"doc_type": "journal_article|preprint|conference_paper|thesis|book|book_chapter|report|slides|not_scholarly",
    "confidence": 0.0-1.0, "reason": "…"}
   ```
   这里的枚举是输出格式，不是关键词表；判断全由模型做。
3. **低置信度 → 收件箱**，你点「是论文 / 不是」。你的判定写进 `decisions`，同一文件永不再问，同时作为后续分类的 few-shot 示例。

隐私：没有标识符的文件里可能有收据、合同、发票，第一页就是你的姓名和金额。这一步只用本地模型（第 17 节决定 4）；只有判成论文的才送云端抽元数据。

#### 6.3.1 本地「类 Jev」判别器

Jev 是「带校准概率的选择器」：只回答封闭集合问题（Choice / Score / Noul），返回概率分布和置信度，不生成文字。Jev 本身没有开源权重，但社区已有本地复刻：decider（Qwen3.5 0.8B/2B/4B，GGUF 只能经 Python 读）、jevmlx（MLX，默认 7B）、openjev（Qwen3.5-4B 冻结）、eve-rlcd（Qwen3-0.6B 微调，研究模型）。它们共同的核心做法很简单：**一次前向，只读最后位置在合法选项标签上的 logits，softmax 成分布**。这个我们在 Rust 里直接做，不必引入它们的 Python 依赖。

**2026-10-27 本机实测**（无下载）：用 MinerU venv 里自带的 llama.cpp `llama-server`（Metal，`-ngl 99`）直接加载已有的 qwen3-1.7B GGUF，`/completion` 带 `n_probs=20`、`n_predict=1`、空 `<think></think>`，7 个文献类型标成 A–G：

| 样本 | 结果 | llama-server 热态 | 对照：Ollama 热态 |
|---|---|---|---|
| bioRxiv 预印本首页 | B 预印本 ✔ | 128 ms | 首次 11.4 s（含加载） |
| 电子发票 | G 非学术 ✔ | 81 ms | 377 ms |
| 克苏鲁规则书 | G 非学术 ✔ | 55 ms | 231 ms |
| 博士论文首页 | D 学位论文 ✔ | 53 ms | — |

prompt 处理约 1800 token/s，比 Ollama 快 3–5 倍，所以运行时选 llama.cpp 直连，不用 Ollama。问题是概率几乎都饱和在 1.0，原始分布过度自信，必须校准后才能当置信度门。

**分阶段方案：**

1. **M2 先上（不下载）**：`crates/chooser`，接口照 Jev 契约（`Choice` / `Score` / `Noul`，返回 `probabilities` + `confidence = (n·pmax−1)/(n−1)`），后端是应用管理的 llama-server sidecar（Metal）读 qwen3-1.7B GGUF 的标签 logits；GGUF 首次启动时复制进应用目录，不再依赖 Ollama 的存储。共享前缀走 `cache_prompt`，多问题一次请求。
   - 每个问题加 `none_of_the_above` 出口；选项顺序随机打乱多跑一次取平均，抵消位置偏置；减去空上下文先验（prior correction）。
   - 记录每次的原始 logprobs、你的最终判定，作为校准数据。
2. **校准**：攒够约 300 条你确认过的样本后，拟合温度缩放；门槛放代码常量：≥ 0.85 直接定、0.5–0.85 进收件箱但预选、< 0.5 进收件箱不预选。确认模式那一周正好攒数据。
3. **不够准再微调**：用云端 LLM 给本机约 1–3 千份首页文本打标签（只用你允许外发的那部分，或你自己确认的标签），用本机已装的 mlx-lm 做 LoRA 微调 Qwen3-1.7B（MLX 在 Apple Silicon 上训练最快），产物融合后导成 GGUF 继续由 llama.cpp 跑。延迟不变。
4. **进程内化（以后）**：sidecar 稳定后，可换成 `llama-cpp-2` crate 在进程内直接读 logits，省掉 HTTP 一跳；或者用 `mlx-rs` 走 MLX。两者的 crate 本机都没缓存，要下载源码（先确认）。

**2026-10-27 真实数据实测**（`crates/chooser`，同一个 1.7B 模型）：

| 输入 | 结果 |
|---|---|
| 575 个未识别 PDF，只看文件名 | 503 个能定下来；TRPG、收据、合同基本判对 |
| 同上，名字定不了的 72 个再看首页 100 / 300 / 600 字符 | 拿不准分别剩 9 / 8 / 3 个，600 字符最好；每次约 0.5 s |
| 209 个 iCloud 占位文件，只看名字 | 200 不是论文、3 论文、6 拿不准，59 s；`Documents/TRPG` 169 个全对 |
| 只有编号的文件名（`s41586-…`、`2302.04761.pdf`、`2026.10.14.759080v1.full.pdf`） | **以 1.0 置信度判成不是论文——错** |

由此定下的规则：
- **先认编号，后问模型。** 文件名或下载来源里能按格式认出 DOI / arXiv / bioRxiv / PMC 编号的，直接当论文候选，不让模型否决；iCloud 占位文件有编号时，下载前就先查元数据。
- **本地有内容的文件不用只看名字**：直接把文件名和首页前 600 字符一起交给模型判断。
- **只看名字只用于 iCloud 占位文件**（没有内容可看），判「不是论文」要求置信度 ≥ 0.9，否则算拿不准。
- 选项里不放「看不出来」：1.7B 模型会把几乎所有东西都塞进去；拿不准用 p 落在 0.25–0.6 表示。
- 「论文的补充材料」单列一类，不复制进论文库。

这个 chooser 不止用于「是不是论文」：后面作品级合并的「是不是同一篇」、Agent 的工具路由、概念归并的「是否同义」都可以先问它，置信度低再交云端 LLM 或你。

### 6.4 文本提取与解析

见第 7 节。

### 6.5 元数据抽取

目标字段：标题、作者（有序，带 ORCID）、日期、期刊/会议、卷期页、DOI、arXiv/PMID、摘要、关键词、语言、类型、开放获取链接、被引数、参考文献列表。

按来源优先级逐字段合并，每个字段记录来源和置信度：

| 优先级 | 来源 | 覆盖 |
|---|---|---|
| 1 | 你手动改的值（locked） | 永远最高 |
| 2 | Zotero 里已有的条目（按 DOI / 文件匹配） | 你整理过的那部分 |
| 3 | Crossref / OpenAlex / arXiv / bioRxiv / PubMed（按标识符） | 正式发表 + 预印本；OpenAlex 给摘要、引用、概念 |
| 4 | 无标识符时：用 LLM 抽出的标题去 OpenAlex/Crossref 检索，标题+第一作者+年份核对一致才采纳 | 漏印 DOI 的 |
| 5 | LLM 从前两页文本抽取（JSON schema 约束） | 中文论文（知网多数没 DOI）、学位论文、报告 |
| 6 | PDF Info / XMP | 兜底，常是垃圾（"Microsoft Word - final_v3.docx"） |

- 摘要：Crossref 经常没有，OpenAlex 部分有，再没有就让 LLM 在前两页定位摘要原文（要求原文摘录，不许改写）。
- 冲突或全部低置信度 → 升级给 Agent 的「补全元数据」任务（有预算上限，见 10.4），再不行进收件箱让你改。
- 外部 API 用礼貌池（Crossref 带 `mailto`），按主机限速，结果缓存。

#### 6.5.1 第 4、5 行的实现：流水线阶段 `extract`（M2，2026-10-27）

位置：`classify` 之后、`index` 之前（iCloud 下载后的流水线同样跑，在 `copy` 之前）。代码：`crates/core/src/extract/`（阶段、提示词、落地检查），按标题查找在 `crates/meta/src/title_search.rs`。

- **候选**：仍未识别（没有 Work）、有文本层（`text_quality` 为 good/poor，扫描件跳过）、classify 判为 `paper`。首页判为 `unsure` 的默认不送（决定 13）；`RunOptions::extract_unsure_min_p` 设成如 0.4 时才连它们一起送，由大模型的 `is_scholarly` 定。
- **模型**：`bulk` 角色（当前 OpenCode Go `deepseek-v4.1-flash`），走和 `Core::chat_request` 同一条网关（`crates/core/src/gateway.rs`），`llm_calls` 里 purpose 为 `extract_meta`；不发 `temperature` / `top_p`。没选 bulk 模型或没存 key 时整个阶段跳过，不算错误。最多 4 个并发。
- **输入**：文件名 + 前两页文本（`pages.jsonl` 缓存，没有就当场抽取并缓存，再没有用 `head.txt`），截到 6000 字符（`TEXT_CAP_CHARS`）；不足 80 字符不调模型，记为 rejected（no readable text）。
- **输出**：严格 JSON（`is_scholarly`、`doc_type`、`title`、`title_en`、`authors`、`year`、`venue`、`abstract`、`keywords`、`language`、`doi`），容忍代码围栏和前后说明文字，但逐字段校验类型；读不出来就再问一次，仍不行算失败。
- **落地检查（确定性，字符串层面）**，阈值是代码常量：
  - 标题：`title_score(title, 文本) >= 0.9`（`TITLE_GROUNDED`），否则整条 rejected，不建 Work；`title_en` 同样要印在文中才保留。
  - 摘要：`title_score >= 0.9`（`ABSTRACT_GROUNDED`）才保留，改写、翻译、概括的一律丢掉。
  - 作者（逐个）、期刊/会议、关键词（逐个）：`>= 0.8`（`NAME_GROUNDED`，比标题低是因为文本层里名字常粘着上标「Li Ming1,2」）。
  - 年份：1900 ≤ 年 ≤ 今年 + 1，且这四位数字确实出现在文本里。
  - DOI：规范化后在去空白的文本里能找到；若这个 DOI 已属于库里另一个 Work，丢掉 DOI（只凭大模型不合并作品）。
- **第 4 行**：标题（或印出的英文标题）主要是拉丁字母时，先查 OpenAlex `/works?search=`，再查 Crossref `query.bibliographic`（各取前 5 条，走原有按主机限速和磁盘缓存）。采纳条件：标题相似度 `>= 0.92`（`TITLE_SEARCH_ACCEPT`）、两边都有年份时相差不超过 1、第一作者姓（family）与印出的第一作者名字中的连续片段一致。采纳后按 DOI 取完整记录、和标识符解析一样合并，外部记录的标题也印在 PDF 里才算 `verified`；字段来源记为 `openalex_title` / `crossref_title`（arXiv/bioRxiv 字段保留原名），外部记录缺的字段（摘要、关键词、语言等）用落地后的大模型字段补，来源 `llm`。
- **第 5 行**：否则用落地后的大模型字段建 Work，来源 `llm`，置信度 0.7 ×（标题/摘要再乘匹配分），语言和类型 0.5；标题印在 PDF 里，所以 `verified = true`。
- **不是论文**：`is_scholarly = false` 或类型为 `not_scholarly` / `supplementary_material` 时不建 Work，未识别列表里显示为「不是论文」（或补充材料），`decided_by = "llm"`，`p_paper` 显示 0.05（`LLM_NOT_PAPER_P`），覆盖本地判别器的结论。
- **中文封面的核对**：封面排成表格时，姓名的字会被拆到不同格子里（「王 … 思 … 涵」），所以 2–4 个汉字的姓名只要按顺序出现在 40 个字符以内就算印在文中（`CJK_NAME_SPAN`）；年份也接受汉字写法（「二○二三年」）。
- **被排版拆开的标题**（2026-10-27 查 7 个失败样本得出）：双栏页眉、带行号的预印本、侧栏夹在标题中间，都会把标题切成几段，中间夹着别的字，甚至后半段排在前面（「cryo-electron tomography Achilleas S. Frangakis ABSTRACT | It's noisy out there! A review of denoising techniques in」）。`title_score` 在找不到连续原文时，再看标题能不能切成至多 3 段、每段原样印出（每段至少 5 个字母，标题至少 4 个词）、互不重叠、都落在 `n + max(12, n)` 个词的范围内；能就给 0.95（`SPLIT_TITLE_SCORE`）。元数据阶段按 DOI 核对记录、本阶段核对大模型标题都用它。另修了两处：同样重叠的窗口取编辑相似度最高的那个（原来取第一个，「in situ Catherine M」挡住了「Catherine M Oikonomou¹」，作者被成批丢掉）；DOI 断在 `-` 后、下一段跟在空格后（Annual Reviews 的「…annurev-biochem-](…) 061516-044741」）也会拼回去。
- **规则变了就重查**：`paperca_meta::TITLE_MATCH_VERSION` 记在设置 `pipeline.title_match_version` 里，变了以后元数据阶段把 `title mismatch` 的文件重新排队（响应有缓存，几乎不发请求）。本阶段核对规则变了就升 `extract` 版本。已经建成的、只靠大模型的 Work 不会自动重读（会换 Work id）；`paperca extract --reread-model-works` 先放掉其中你没动过的（没有标签、笔记、集合、锁定字段，且每份文件都是 `llm` 建的），再按新规则读一遍。
- **同一文档的另一份**：只靠大模型读出标题的两个 PDF，如果标题去掉空白后完全相同（如学位论文的署名版和盲审匿名版），挂在同一个 Work 下，后来的那份只补前一份缺的字段。有公开记录的论文照旧按 DOI 等标识符合并。
- **版本与重试**：每个 blob 记 `extract_version = extract-v4/<provider>/<model>`、结果（accepted / rejected / not_paper）、原因和校验后的 JSON（迁移 6，`blobs.extract_*`）；版本变了才重做，且只重做仍没有 Work 的。模型不可用、两次都读不出 JSON、标题查询网络失败都不落库，下次运行重试。
- 关键词存 `works.keywords_json`，进全文索引；`title_en` 只存在 `extract_json` 里。
- 命令行：`paperca extract [--limit N] [--dry-run] [--reread-model-works]`，dry-run 照样调模型和标题查询，但不写库。
- 已知局限：中文论文印了英文题名时，按标题查找要求第一作者姓一致，而大模型给的是中文姓名，通常对不上，于是落到第 5 行；作品级合并（6.6）还没做，同一篇的两份不同 PDF 会各建一个 Work。

#### 6.5.2 书（2026-10-28）

书和论文的识别方法不同：书的前两页通常是丛书页、半书名页，书名页和版权页在第 3–10 页；书的标识符是 ISBN，不一定有 DOI；Crossref 里书的 `container-title` 是丛书名，不是期刊。原来流水线只看前两页、只认 DOI/arXiv，本地判别器又把所有书都判成「不是论文」，学术书于是从来没进过查询和抽取（实测 68 个被判为书的文件，大多是跑团规则书，也有 Springer 专著、Methods in Molecular Biology、显微技术专著）。现在书单独走一条路：

1. **前置页（阶段 `front`，在 `ocr` 之后、`metadata` 之前）**：30 页以上的文档读前 12 页（`FRONT_MIN_PAGES` / `FRONT_PAGES`），没有文字层的页用 OCR（共用 OCR 缓存），按页标 `[page N]` 写进 `parsed/<sha>/front.txt`。从中再找一遍标识符，新增的 ISBN / DOI 并入 blob 的标识符；没有 Work 的 blob 因此回到元数据队列。代码 `crates/core/src/front.rs`，迁移 8 的 `blobs.front_*`。
2. **ISBN**：`crates/pdf/src/ids.rs` 只认紧跟 `ISBN` / `eISBN` 字样的号码，文件名里的 978/979 开头号码也认（出版社常按 ISBN 给文件命名）；一律校验校验位，ISBN-10 转成 ISBN-13。
3. **元数据**：DOI、arXiv 都没对上时，按 ISBN 查 Crossref（`/works?filter=isbn:`），只取整本书类型（`book` / `monograph` / `edited-book` / `reference-book`）且 ISBN 列表里有它的记录，再按 DOI 取完整记录。核对标题时除了前两页也看前置页（书名在第 3 页也算印出）。Crossref 书记录：`container-title` → `series`，`publisher`、`isbn-type` 照存，没有作者时用编者；章节类型的 `container-title` 第一项是书名（存 `venue`），第二项是丛书。OpenAlex 的 source 类型为 `book series` 时同样存成 `series`。新字段 `works.isbns_json` / `publisher` / `series`（迁移 8）。整本书按 ISBN 认同一个 Work；章节和书共用 ISBN，所以只有两边都是整本书类型时才按 ISBN 合并。
4. **是不是学术书（`classify` 的第二问）**：首页判别器判为 `book_or_chapter` 的未识别文件，再用本地判别器问一次「学术书（专著、教材、论文集、方法/实验手册、会议录、学科手册及其章节），还是游戏规则书、小说/大众读物、办公/软件/设备手册」，看前置页开头 1500 字。`p ≥ 0.6`（`BOOK_SCHOLARLY_MIN`，和论文的 `PAPER_MIN` 同一个标准）记 `book_label = scholarly`，成为抽取候选；其余不送云端。最初设成 0.5，实测化学所的《财务速查手册》正好打 0.5，前置页被送去云端（云端模型判为非学术，没有收录），所以提高到 0.6。「学术」的范围按你的判断（2026-10-28）：教材（如《College Writing Skills with Readings》）和学科性的设计/参考书（如 CRC Press 的《Building Blocks of Tabletop Game Design》）都算学术书，要收；跑团规则书、模组、小说、办公手册不算。以后校准阈值或改判别选项时，用这几本当正反样例。
5. **抽取**：学术书送给大模型的是前置页（最多 12000 字），提示里写明书名取书名页上的书名，丛书名、半书名页、出版社名都不是书名，编者算作者，年份取版权页，ISBN 照抄；章节则 title 是章节标题、venue 是书名。`doc_type` 增加 `book` / `book_chapter`，落库为 `book` / `book-chapter`。新增的 `publisher`、`series` 按名字核对，ISBN 要求校验位正确且数字确实印在文中。版本升为 `extract-v4`。
6. **重读**：`paperca index --reread-model-works` 在各阶段之前放掉没动过的、只靠大模型建的 Work，它们的文件从前置页、元数据开始整条重走（`paperca extract --reread-model-works` 只重做抽取）。
7. **界面**：列表里书和章节前面标「书」/「书的章节」，没有期刊时显示出版社；详情显示出版社、年份、丛书和 ISBN；侧栏「书」只列书和章节（`list_works` 的 `books_only`，`LibraryStats.books`）。

### 6.6 作品级合并（不同文件，同一篇）

1. 同 DOI / arXiv 号 / PMID → 同一 Work。
2. bioRxiv/arXiv 预印本 ↔ 正式发表版：bioRxiv API 和 OpenAlex 都给「已发表为」链接 → 合并为同一 Work 的两个版本。
3. 都没有标识符：按「规范化标题 + 第一作者 + 年份」分块找候选对，再用标题+摘要向量相似度筛，边界情况交 LLM 判「是不是同一篇」，仍不确定的放进「重复项」让你判。
4. Work 下列出所有版本，你可以指定「主文件」（点开时打开它）。

### 6.7 下载文件夹自动整理

```
FSEvents / 定时检查（默认每小时）/ 开机
   │
   ▼
就绪判断：跳过 .crdownload/.download/.part 等临时文件；文件大小 30 s 不变；没有进程正在写
   │
   ▼
哈希 → 已在论文库里？──是──► 不搬；提示「这份是重复的，移到废纸篓？」（默认不自动删）
   │否
   ▼
分类（6.3）+ 元数据（6.5）
   ├─ 论文且高置信度 ──► 自动模式：直接搬进论文库并通知（可撤销）
   │                    确认模式：进收件箱，显示「将移动到 …/2026/Smith2026-….pdf」
   ├─ 不确定 ──────────► 收件箱等你
   └─ 不是论文 ────────► 原地不动，记住，以后不再看它
```

- **命名模板**（可改）：`{year}/{first_author_family}{year}-{short_title}.pdf`；非法字符清理；重名追加 `-2`；中文标题保留中文。原文件名存数据库，搜得到。
- **移动**：同一卷用 `rename(2)`（原子）；跨卷用 `copyfile(3)` 带全部扩展属性复制 → fsync → 校验 SHA-256 → 删源。下载来源（WhereFroms）和隔离属性都保留。
- **两阶段日志**：移动前写 `moves(phase=planned)`，完成后改 `done`；启动时检查 `planned` 的记录收尾，崩溃也不会丢文件。
- **撤销**：通知和收件箱里都有「撤销」，目标文件没被改过就搬回原处。
- 子文件夹（如 `Downloads/论文集`）：首次发现时问你是「整体搬进论文库」「逐个处理」还是「不管」。

#### 6.7.1 已实现的部分（2026-10-28）

代码：`crates/core/src/organize.rs`（计划、执行、撤销），`crates/core/src/filing/`（命名、日志化的复制 / 移动 / 移到废纸篓 / 撤销 / 崩溃恢复，iCloud 导入也用它）；界面 `ui/src/OrganizeView.tsx`，侧栏「下载整理」。

- **范围**：`~/Downloads` 里的 PDF，用的是扫描已经记下的文件和判断结果，本模块自己不做任何判断。
- **子文件夹**：每个第一层子文件夹（如 `Downloads/论文集`）只要里面有论文库还没有的论文，就在「下载整理」里问一次「逐个整理 / 不管」，答案按文件夹路径记在设置 `organize.subfolders`；逐个整理的，里面任何深度的文件和第一层的一样进计划（自动模式也会自动移），不管的以后不再问，可以点「改」重新选。「整体搬进论文库」没有做：论文库按年份和作者命名，整体搬会破坏这个结构。
- **计划**：已认出（有 Work）且论文库里没有同一份字节的 → 移进论文库，目标 `{年份}/{作者}{年份}-{标题}.pdf`（重名时执行那一刻再加 `-2`）；论文库里已有同一份的 → 「原文件移到废纸篓」，默认不勾；没认出的不动；30 秒内改过的、还没算指纹的留到下次（`SETTLE_SECS`）。
- **执行**：先核对文件指纹和扫描时一致，再写日志 `moves(kind=move, planned)`；同一卷用 `renamex_np(RENAME_EXCL)` 原子改名，files 表的那一行跟着改路径、变成 `managed`，日志 `committed`。跨卷时走已有的「复制 + 校验」，再把原件移到废纸篓（`NSFileManager trashItemAtURL`，Finder 里也能「放回原处」）。从不 unlink 用户文件。迁移 9 让 `moves.kind` 允许 `trash`。
- **撤销**：最近 30 天、没撤销过的移动和移到废纸篓都列在「最近整理过的」里；目标文件字节没变、原位置空着才放回，files 表跟着改回 `linked`。
- **崩溃恢复**：启动时 `planned` 的移动：源没了、目标在且指纹对 → 补记完成；否则记失败（文件没动过）。移到废纸篓的：源还在 → 失败；源不在 → 补记完成（不知道废纸篓里的具体位置）。
- **静默**：自动移动不发系统通知（2026-10-28 你定的；试过 `UNUserNotificationCenter` 版本后去掉了）。每一次移动都列在「下载整理」的「最近整理过的」里，可以撤销。
- **定时检查**：应用启动 1 分钟后、之后每 `inbox_check_interval_minutes` 分钟（每轮重新读设置，改了不用重启），只扫 `~/Downloads`，对新文件跑一遍各阶段（指纹、读取、OCR、前置页、元数据、判别、抽取、索引），不更新「上次扫描」时间，也不改被系统挡住的文件夹列表（`RunOptions::downloads_check`）。有扫描在跑或整理关着时跳过。「下载整理」页标题旁可以切确认 / 自动 / 关和间隔（5 / 15 / 30 / 60 分钟），命令 `set_organize_settings`，命令行 `paperca config organize --mode auto --every 5`。
- **自动模式**（设置里的「下载文件夹整理：自动」）：每次扫描在抽取之后、建索引之前，把计划里所有「移进论文库」的直接执行，只靠大模型读出、没有公开记录的也算（2026-10-28 你定的：反正能撤销）。只有成了 Work 的才在计划里，也就是论文和判为学术的书，规则书、发票等永远不动；移到废纸篓永远要你自己点。默认是确认模式。
- **不重复扫**：每轮检查只列一遍文件夹，用记下的大小、修改时间、inode 判断哪些是新的或改过的，只有它们才算指纹、往下走；各阶段的结果都带版本存在 blob 上，没变就不重做。实测空转一轮 0.6 s（列文件 0.16 s，其余是打开索引），没有网络请求、没有模型调用。命令行 `paperca check-downloads` 跑一轮并打印各阶段做了多少。定时检查直接遍历下载文件夹，不用 Spotlight：刚下载的文件 Spotlight 要过一阵才收录，实测会漏掉（`paperca_scan::discover_walking`）。应用开着时命令行写不了搜索索引（tantivy 的写锁在应用手里），这时命令行的检查会在建索引那一步报错，前面各步照常完成。
- 命令：`organize_plan` / `organize_apply { paths }` / `organize_undo { move_id }` / `organize_recent`；命令行 `paperca organize` 只打印计划。第一次在真实下载文件夹上干跑：82 个会移进论文库，76 个没认出的不动。

### 6.8 Zotero 导入（可选）

只读打开 `zotero.sqlite`（先复制一份，Zotero 运行时会锁库），按附件路径和 DOI 匹配，把条目元数据、标签、集合导入为高优先级来源。Zotero 的文件原地索引，不移动、不改名。

---

## 7. PDF 解析与本地 OCR

### 7.1 「Firecrawl 的 PDF 解析工具」是什么

指的是 **[firecrawl/pdf-inspector](https://github.com/firecrawl/pdf-inspector)**：Rust crate，MIT 许可，v1.25.2（2026-09-28），约 1.97 万星，仍在活跃开发；带 Python/Node/WASM 绑定和 `pdf2md` / `detect-pdf` 两个命令行。

- **文本层**：基于 `lopdf`，自己做 CID/ToUnicode 字体解码、多栏阅读顺序、表格和标题检测；不渲染页面就能逐页分类（每份 10–50 ms）：TextBased / Scanned / ImageBased / Mixed，并给出 `pages_needing_ocr`。输出每页 markdown，或带坐标、字体的 JSON。
- **它其实已经自带本地 OCR**：`ocr` feature（默认关闭）只渲染需要 OCR 的页（pdfium），用 PP-OCRv6 Small（`oar-ocr` + ONNX Runtime，约 31 MB，Apache-2.0）识别，只用 CPU。官方说 macOS 上这条链路还是 preview（CI 只测 Linux x64）。
- **「大规模批量」是 Firecrawl 托管服务的能力**：托管的 Fire-PDF 引擎闭源（GPU 版面模型 + GLM-OCR）。这个库一次只处理一个文件，没有多文件批处理接口，批量调度由我们自己的 `jobs` 来做。
- Firecrawl 主仓库是 AGPL-3.0，OCR 走远程服务，不从那里拿代码。

### 7.2 改造方案

fork 一份放在 `vendor/pdf-inspector`（通用化的部分争取提 PR 回上游），改四处：

1. **把 OCR 编排改成泛型。** 它的一键入口 `process_pdf_with_ocr`（`src/vision/pipeline.rs`）写死了 `PdfiumRenderer` + `OarOcrEngine`，编排逻辑在私有的 `run_and_fuse_ocr_chunks` 里。改成 `process_pdf_with_ocr_using<R: PageRenderer, O: OcrEngine>(…)`，补丁不大。
> 2026-10-27 实际做法：**没有 fork**。T1 只需要「渲染一页 + 识别」，直接写在 `crates/pdf/src/ocr.rs`（CoreGraphics 渲染 + `objc2-vision`），自带一个很小的 `OcrEngine` trait（便于测试和以后接 PP-OCRv6），融合逻辑在 `crates/pdf/src/fuse.rs`。下面的 fork 方案留到真要用 pdf-inspector 的 OCR 编排或 PP-OCRv6 时再说。

2. **新增 `AppleVisionEngine`。** 实现它已有的 `OcrEngine` trait（`src/vision/contracts.rs`）：用 `objc2-vision` 调 `VNRecognizeTextRequest`（accurate 模式，语言 `zh-Hans` + `en`）。这个 trait 要的输出是「文本行 + 四点多边形 + 置信度」，Vision 正好给这些。系统自带，不用下载，内存占用小。估计几百行。
3. **保留 PP-OCRv6 作第二引擎**，在 Vision 的中文效果不够时切换。设成 `ModelDownloadPolicy::Offline`，模型放应用目录；首次启用时下载 31 MB（先确认）。
4. **VLM 不走 `OcrEngine`。** MinerU 这类 VLM 直接输出整页 markdown，不是「行 + 多边形」，塞不进那个 trait。另立一个文档级的 `DeepParser` trait，绕过融合，按页替换 markdown：

```rust
// crates/pdf/src/deep.rs
#[async_trait]
pub trait DeepParser: Send + Sync {
    fn id(&self) -> &str;
    /// 网关在线？本机 MinerU 能起？
    async fn available(&self) -> bool;
    async fn parse(&self, pdf: &Path, pages: PageRange) -> Result<Vec<ParsedPage>>;
}
// 实现：RemoteMinerUGateway、LocalMinerU（mineru server，按需启动，空闲 10 分钟停）、
// 以后可加 OarOcrVl（oar-ocr-vl，Candle + Metal，纯 Rust，摆脱 Python）
```

打包：随应用带 libpdfium（固定 153.0.7988.0）；启用 PP-OCRv6 时再带 libonnxruntime 1.27.0，启动时设 `PDFIUM_LIB_PATH` / `ORT_DYLIB_PATH`。以后想去掉 dylib，渲染可以换纯 Rust 的 `hayro`。

### 7.3 三层解析与路由

| 层 | 何时用 | 引擎（按顺序回退） | 本机速度 | 产物 |
|---|---|---|---|---|
| **T0 文本层** | 所有 PDF | pdf-inspector | 10–50 ms/份 | 每页 markdown + 页面分类 |
| **T1 OCR** | T0 报告需要 OCR 的页（扫描件、图片页） | Apple Vision（已做）→ PP-OCRv6（未做） | Vision 实测热态 0.4–0.75 s/页（见下） | 和文本层逐页融合后的文本 |
| **T2 深解析** | 你点「深度分析」、Agent 需要公式/表格、抽参考文献、空闲时处理收藏 | 局域网 OCR 服务 网关 → 本机 MinerU2.5-Pro | 本机热态 8.5 s/页，15 页论文约 2 分钟 | 带 LaTeX 公式、表格、正确阅读顺序的 markdown |

- 元数据只要前两页：扫描件先只 OCR 前两页（几秒），全文 OCR 放后台。

#### 7.3.1 T1 已实现（2026-10-27）

- **引擎**：`crates/pdf/src/ocr.rs`，macOS 用 Vision（下面几条），Windows 用系统自带的 Windows.Data.Pdf + Windows.Media.Ocr（`crates/pdf/src/winrt.rs`，见第 18 节），别的平台 `ocr_available()` 为 false。macOS：CoreGraphics 渲染裁切框（crop box），按页面 `/Rotate` 摆正，白底 8 位灰度，长边 2000 px（A4 约 170 dpi）；Vision `VNRecognizeTextRequest`：accurate、语言纠错开、**自动检测语言**，候选语言 `en-US` + `zh-Hans`。每页一个受保护的线程（panic 隔离、自动释放池），单页限时 60 s；全进程最多同时识别 2 页。版本串 `vision-1:accurate:auto(en-US,zh-Hans):lc:gray2000`，改设置就改它，结果按它重做。
- **语言设置是实测出来的**：固定语言列表时 Vision 只用第一个语言的识别器。`zh-Hans` 在前，英文论文的标点变成全角（「，」「（」），置信度掉到 0.5 左右；`en-US` 在前，中文整页丢掉；自动检测两种都对。
- **首个请求要等神经网络引擎编译模型**：每个进程第一次识别时，Vision 要等系统共用的 `ANECompilerService` 编译模型。实测每个新编译出来的程序（测试二进制、命令行、每次重新打包的应用）第一次识别都要约 60 s，之后同一个程序再启动就是毫秒级；这个服务忙的时候（它在给别的进程编译，CPU 98%）还会更久，所以第一页限时放宽到 300 s，并且第一页单独跑，后面的页才并行。超时只算「暂时失败」，不记结果，下次运行重试。
- **本机实测**（M1 Max，热态）：APMIS 1988 扫描件 8 页 3.7 s（0.46 s/页），Biophys J 1997 两页 0.74 s/页，Histochem J 1975 两页 0.41 s/页；一页排得很密的 J Histochem Cytochem 首次冷启动 1.9 s/页。整库跑一遍（数据库副本）：178 个候选，176 个处理完（2 个在 `~/Documents` 下，命令行没有读取权限，留着下次），141 个读出了字、35 个什么也没读出（多是应用图标、照片），总耗时 271 s（2 路并行），每个 blob 中位数 1.1 s、p90 3.6 s、最慢 38 s。读出字以后：3 篇凭新认出的 DOI 直接查到元数据（APMIS 那篇就是），以前只能看文件名的扫描件改由首页判断（`biophysj00039-0484.pdf` 等三篇判为论文，p = 1.0）。
- **哪些 blob 进 `ocr` 阶段**：前两页文本质量 `empty` / `poor`，或 pdf-inspector 标了第 1、2 页需要 OCR（标记存在 `blobs.ocr_pages_json`；迁移 7 之前检查过的没有标记，`Scanned` / `ImageBased` / `Mixed` 的都进），且没有用当前版本识别过。
- **逐页融合**（`fuse.rs`，纯格式度量）：一页的文本层被标记、为空，或 OCR 读出的字多出一半以上，就用 OCR 文本；否则保留文本层。前两页融合后重写 `head.txt`，重算文本质量和标识符；没挂作品的 blob 回到元数据查询（没有标识符就是 `no identifier`），classify、extract 的结论和模型给的文献类型清空重来；已挂作品的保留作品，只重建索引。
- **全文**：`pages.jsonl` 里被标记或为空的页也做 OCR，每个 blob 最多 80 页，超出的页留空并记在 `pages.ocr.json`（`ocr_pages` / `skipped` / `failed`）；OCR 之前写的缓存读到时重建，迁移 7 把含图片页的作品标成待重建索引。extract 阶段只要前两页，所以只 OCR 到 2 页，全文读的时候再补齐。每页识别结果缓存在 `parsed/<sha>/ocr.jsonl`（按版本串），前两页不会识别两次。
- Agent 读到的扫描件原文就是 OCR 文本；只有 OCR 也读不出字时才说「这篇没有文字层」。
- MinerU 服务常驻约 4.3 GB，所以按需启动、空闲 10 分钟后停掉。
- 结果缓存在 `parsed/<sha256>/`，缓存键 = (层, 后端, 模型版本)。

### 7.4 OCR 模型选型

结论：**不用下载新的 OCR 模型。** 2026-09 的 OmniDocBench v1.6 榜单上，≤ 4B 的头部模型：

| 模型 | 参数 | 许可 | 总分 / 公式 CDM / 表格 TEDS |
|---|---|---|---|
| TeleOCR | 1.2B | Apache-2.0 | 96.91 / 96.6 / 96.8 |
| OvisOCR2 | 0.8B | Apache-2.0 | 96.47 / 97.5 / 94.6 |
| PaddleOCR-VL-1.6 | 0.9B | Apache-2.0 | 96.34 / 97.5 / 94.8 |
| **MinerU2.5-Pro-2605（本机已有）** | 1.2B | Apache-2.0 | 95.72 / 97.15 / 93.62 |
| GLM-OCR | 0.9B | MIT | 95.22 / 97.2 / 92.8 |

分数多为作者自报。本机已有的 MinerU2.5-Pro 比榜首低约 1.2 分，公式识别基本同一水平，为这点差距下载 2 GB 再做一遍集成不划算。以后要换，首选 PaddleOCR-VL-1.6，生态最全（llama.cpp、mlx-vlm、Candle 都支持）。

不用 GROBID：它要 Java，桌面上实际得跑 Docker（我们不用 Docker）；文档写着完整版镜像约 8 GB 且只支持 amd64。「标识符 + 元数据 API + LLM」已经覆盖它的头信息抽取功能。

### 7.5 论文配图（2026-11-25）

目的：列表里只有标题和作者，一屏论文长得都一样。打开过的论文取几张图，在列表行标题下排成一行缩略图，右侧详情栏再给一个图片网格，一眼认出是哪篇。

- **触发**：阅读器把 PDF 加载好 2 秒后，界面调 `extract_figures(sha256)`，后端起一个后台线程提取，不挡阅读。没打开过的论文不提取（不为整库批量跑）；同一个文件正在提取时再调直接略过；全进程一次只渲染一篇。提取完发 `figures-changed`，列表和详情栏重新读一次。
- **提取（`crates/pdf/src/figures.rs`）**：`parsed/` 里只有逐页文字，没有版面框，所以没有现成的图表区域可用。做法：用 `lopdf` 读每页内容流（前 20 页），跟着 `q`/`Q`/`cm` 记下当前变换，遇到 `Do` 就算出这张位图在页面上的外框，穿透 Form XObject（最深 4 层）。**不解码位图**：外框算出来后，让系统渲染器画整页（`page_png`，macOS CoreGraphics、Windows.Data.Pdf），按外框裁出来，所以各种滤镜、遮罩、色彩空间都不用管。只用几何和尺寸筛：
  - 位图至少 80 px 短边、2.4 万像素；在页面上至少占页面面积的 2%、宽高各 6%。
  - 长宽比（按实际画出的尺寸）不超过 5:1，去掉细条。
  - 占页面面积超过 85% 的去掉（扫描件、背景）。
  - 完全落在页眉或页脚带（上下各 9%）里的去掉。
  - 同一个位图对象出现在 3 页或更多页上的去掉（期刊 logo、装饰）。
  - 一张整个在另一张里面的（面积 80% 以上重叠）去掉。
  - 蒙版图（`ImageMask`）不算。
  - 裁出来几乎没有对比度（标准差小于 4，空白或没画出来）的丢掉。

  剩下的按「面积 ÷ (1 + 0.15 × (页码 − 1))」排序，取前 6 张，按阅读顺序（页码、从上到下）存。不看图注文字，不用任何关键词，也没有语义判断。**取舍**：只有矢量绘制的图（matplotlib 直接出的 PDF 曲线）没有位图可找，取不到；扫描件整页是一张图，被「整页」规则排除；这两类的行保持现状。
- **缩略图**：裁出的图按面积平均缩到长边 640 px（详情栏、放大预览用）和 320 px（列表行用），不放大；编码成 JPEG（工作区里没有图像库，`crates/pdf/src/jpeg.rs` 是一个很小的基线编码器，标准 Annex K 表，4:4:4）。
- **缓存**：`<数据目录>/figures/<blob sha256>/`，里面 `<n>.jpg`、`<n>.s.jpg` 和最后写的 `index.json`（`{ version, figures: [{ n, page, w, h, sw, sh }] }`）。先写进 `<sha>.tmp-*` 再改名，中途崩溃不留半成品。`index.json` 存在就是「做过了」，没有合格的图也写一个空索引，所以重复打开不重复提取；`version`（规则版本，`figures::VERSION`）变了才重做。不用数据库表，也没有迁移。
- **保存期限**：配图随论文长期保存，不设过期、不做 LRU、容量淘汰，设置里也不提供清空。只清孤儿：启动时、每次扫描结束和「不是论文」移出一篇之后各查一次，后台线程把 `figures/` 里 sha 在库里已没有任何记录的目录删掉。**「库里有记录」指**：`blobs` 里有这个 sha，或 `files` 里有行指向它，或某个作品的 `primary_blob_sha` 是它。文件只是暂时离线、iCloud 没下载、硬盘没插，记录都还在，所以配图不动。被「不是论文」移出的作品，它文件的记录和判决还留在库里，配图也跟着留到记录本身没了为止。清理幂等；超过 1 小时的 `*.tmp-*` 暂存目录也一起清。
- **读取**：`figure_overview` 返回每个有配图的作品（主文件优先）的图片列表；图本身桌面端走 `paper://localhost/fig/<sha>/<n>.jpg`（小图 `<n>.s.jpg`，只认这两种名字，别的 404），远程浏览器走只读命令 `figure_image` 得到 `data:` URL。`extract_figures` 会写磁盘，不在远程白名单里；远程浏览器打开论文不会触发提取，但能看到本机已经取好的图。
- **界面**：列表行在标题、作者期刊那行下面放最多 5 张、高 52 px 的缩略图（宽按图的比例，40–96 px，`object-fit: cover`，圆角，懒加载），没图的行高度不变。列表是虚拟滚动，所以 `VirtualList` 改成支持逐行高度（`rowHeight` 可以是函数，前缀和 + 二分定位），有图的行比没图的高 58 px；键盘上下选中、滚动到可见都按每行的真实高度算。按意思找的结果列表同样显示。侧栏论文树不显示图。详情栏在元信息之后、摘要之前有「配图」网格，点一张放大成灯箱，←/→ 切换，Esc 或点背景关闭。
- **设置**：「存储」里多一行「论文配图」，只显示大小。

---

## 8. 索引与检索

### 8.1 全文索引（关键词）

tantivy，字段与权重：标题 ×3、作者 ×2、摘要 ×1.5、关键词、正文分块、期刊；年份、类型、标签、集合做快速过滤字段。中英文混合文本需要中文分词（见 8.4）。

### 8.2 向量（语义）

- 两级向量：作品级（标题 + 摘要）用于「找相关论文」和图谱相似边；分块级（约 512 token，带页码）用于 Agent 引用原文。
- 规模估算：2000 篇 × 约 60 块 ≈ 12 万个向量。1024 维 float32 约 490 MB，int8 量化后约 120 MB——单机完全够。

- **已实现（2026-10-28）：Google `gemini-embedding-2`（多模态），不用本地模型。** 你提供了 Google key，选了它（「多模态，还能看图」）。代码 `crates/embed`（API 客户端：批量 `batchEmbedContents`、429/5xx 退避、key 只放请求头）和 `crates/core/src/vectors.rs`（阶段 `embed`、内存向量检索）；迁移 10 的 `embeddings` 表。
  - **嵌入什么**：每个作品一个向量（`title: … | text: 摘要`，没有摘要用前两页）；主 PDF 每页一个多模态向量（这一页的文字 + 整页 512 px 彩色渲染图，合成一个向量），每个作品最多 200 页。扫描页、图表页因此也有向量。768 维，模型返回已归一化。`gemini-embedding-2` 不收 task type，文档用 `title: … | text: …`、查询用 `task: search result | query: …` 前缀区分。
  - **不重复**：每个向量带 `version = google/gemini-embedding-2/768` 存着，阶段只补缺的；换模型或维度才重算。嵌入时直接读已有的页面文本缓存（不管有没有经过 OCR，页面图已经带上了），没有缓存才抽文字层，不在这里跑 OCR。
  - **发出去的内容**：所有作品的标题、摘要、每页文字和每页的渲染图都发给了 Google 的 API。这是你选的；免费层的条款允许 Google 用提交的内容改进产品，付费层不会。
  - **费用与速度**（实测）：每个页面向量约 1200 token（文字加一张图）；全库 8720 页约 1100 万 token，按 Google 标价约 2–3 美元。4 个作品并行、每个 2 批在途，约每秒 10 个向量。每次请求记进 `llm_calls`（purpose `embed`）。
  - **检索**：当前版本的全部向量载入内存（约 9000 × 768 维，27 MB），查询向量和它们点积，作品按「作品向量和各页向量里最高的那个」排序，并记下最相关的页。「按意思找」里它和关键词检索同时进行，结果按 RRF 融合（向量列表算 3 份），候选里附上最相关那一页的开头给模型参考，结果带页码，「打开 p.N」直接跳到那一页。助手多了工具 `semantic_search`。
  - **两段出结果**：加了向量召回后候选更杂，挑选那一步的推理模型实测要 25–50 秒。所以回车后先用查询向量直接排出「按意思最接近的」（`find_quick`，一次嵌入调用约 2 秒），模型挑好、写好理由后再整体替换（`find_papers`，候选 24 篇）。
  - 定时检查下载文件夹和每次扫描都会跑这个阶段，新收进来的论文自动有向量。
  - **相似论文**（详情里，`similar_works`）：用这篇的作品向量（没有就用各页向量的平均）和其他作品的所有向量比，每篇取最高的那个，不调接口。只比作品向量不够：没有摘要的作品，作品向量来自前两页，和别人的摘要向量对不上（实测同一篇的预印本和正式版只排到第 9）。标题几乎相同的作品（`title_similarity ≥ 0.9`，字面比对）放在最前面，注明「可能是同一篇的另一个版本」。
  - **以图搜论文**（`find_by_image` / `find_by_image_file`）：搜索框里粘贴图片、把图片文件拖到窗口上，或者点搜索框旁的图片按钮选一张（PNG / JPEG，≤ 10 MB，按文件头识别格式），把这张图单独嵌入成查询向量，和各页的「文字 + 页面图」向量比，结果带页码。一次嵌入调用约 2–3 秒。实测拿一页的渲染图去搜，第一名就是那篇的那一页。
  - 没存 Google key 时整个阶段跳过，「按意思找」照旧只用关键词。命令行 `paperca embed [--limit N]`。
- 原计划（未采用）：嵌入模型：**Qwen3-Embedding-0.6B**（Apache-2.0，1024 维、可截短，32K 上下文，C-MTEB 66.33，中英都强），用 llama.cpp 的 embedding 模式（`llama-server --embedding`，Metal）跑 GGUF 版，和判别器共用同一套 sidecar 管理。这是整套设计里唯一需要新下载的模型，约 0.6–1.2 GB，下载前先确认。备选 bge-m3（MIT，同时出稠密和稀疏向量）。不用 jina 系列（CC BY-NC）。
- 吞吐估算（未实测）：每秒 10–14 个 512-token 块，8 万块约 1.5–2.5 小时，后台慢慢跑。先算作品级向量（2000 条，几分钟），分块向量随后补齐。

### 8.3 混合检索

关键词 top-100 + 向量 top-100 → RRF 融合（k=60）→ 按过滤条件裁剪 → 返回。Agent 模式下再由 LLM 读摘要做精排。

搜索框一个就够：
- 直接输入 → 即时混合检索结果，毫秒级，按 Work 聚合（多个版本只出一条）。
- **回车 → 按意思找**（2026-10-27 已做，`crates/core/src/find.rs`，命令 `find_papers`，命令行 `paperca find "…"`）。一句话如「我想找李雪明那篇二次电子的文章」，关键词检索找不到：元数据里作者写作 "Xueming Li"，标题是 "secondary-electron imaging"。做法是两次 `bulk` 模型调用夹一次本地检索：
  1. 规划：模型把这句话改写成至多 8 条关键词查询（中英文、同义说法、人名的各种写法，以及人名和主题词的组合）和可选的年份范围；
  2. 每条查询在全文索引里取前 15 条，RRF（k=60）融合，取前 40 篇作候选；
  3. 挑选：模型读候选的标题、全部作者（最多 30 位）、年份、期刊、关键词和摘要前 400 字，返回符合的，按符合程度排序，每篇一句理由；只接受候选里的 id。
  回复读不出来就再问一次。实测这句话 9 秒找到两篇（预印本和正式发表版），理由写明「李雪明（Xueming Li）是作者之一」。还没有向量检索；M3 做好嵌入后把向量召回并进第 2 步。界面上改一下搜索框里的字就回到即时的关键词结果；用 ↑/↓ 选中以后回车照旧打开论文。
- 点「问 Agent」或以 `?` 开头 → Agent 模式：流式显示它在搜什么、读了哪几篇，最后给带引用的回答，引用可点开到 PDF 对应页。

### 8.4 中文

标题、摘要、正文统一走 jieba 分词 + 英文词干化的组合分词器；中英混排的查询（「cryo-ET 亚断层平均」）两种分词结果都进查询。向量检索天然跨语言：用中文问也能搜到英文论文。

---

## 9. 知识图谱与论文关联

### 9.0 已实现（2026-10-28）

流水线阶段 `graph`（`embed` 之后；命令行 `paperca graph` 单独跑），代码 `crates/core/src/graph/`（`mod.rs` 阶段、`louvain.rs` 社区划分、`query.rs` 给界面读），存储 `crates/store/src/graph.rs`，迁移 11 加了 `topics` / `work_topics`（`edges`、`concepts`、`work_concepts`、`paper_cards` 迁移 1 就有）。

- **引用边**：元数据记录里的 OpenAlex `referenced_works`，按 OpenAlex id 对上库里的作品，每次扫描全部重建，不发请求。实测 225 篇有参考文献列表，库内引用边 734 条。还没有深解析参考文献表，没有 OpenAlex 记录的论文（学位论文、只靠大模型读出的）暂时没有引用边。
- **相似边**：每篇用语义向量取最近 5 篇（`SIMILAR_K`），相似度 ≥ 0.85 才连，无向去重。实测 424 条。
- **论文卡**：每篇一次 `bulk` 模型调用，读标题、摘要和前置页 / 前三页（≤ 8000 字），写 `{question, approach, materials, findings, concepts}`，中文；概念 3–10 个，用论文自己的术语，kind 为 method / technique / instrument / task / dataset / organism / material / other。按模型和提示词版本（`card-v1`）缓存，`llm_calls` purpose `paper_card`。详情里显示，注明是大模型写的。
- **概念归并**：先把去掉大小写、空格、标点后相同的合并（字面）；再给概念名算向量，同一 kind 里相似度 ≥ 0.88 的连成候选组，一批 25 组交给模型判断哪些是同一个东西、选规范名（purpose `concept_merge`），只接受候选里的 id。不写同义词表。
- **研究主题**：在引用边（权重 1）加相似边（权重 = 相似度）上跑 Louvain（自己实现，确定性），≥ 3 篇的社区才成为主题；每个主题由模型根据前 20 篇标题和常见概念起中文名和一句说明（purpose `topic_name`）。成员没变的主题（按成员 id 的哈希）沿用原来的名字，不再调模型。
- **界面**：侧栏「图谱」：左边主题 / 概念两个列表，中间是主题全部论文或以一篇为中心两跳以内（最多 60 篇，引用优先）的关系图，节点颜色 = 主题，实线箭头 = 引用、虚线 = 相似；单击在右边看详情，双击打开，「以选中的为中心」接着走。力导向布局自己写在 `ui/src/GraphView.tsx`（≤ 120 个节点，几百步），不引新的库。详情里多了「论文卡」和「关系」（主题、概念标签、库内引用 / 被引），点主题或概念跳到图谱。
- 类型化关系（延续 / 用了其方法 / 矛盾……）、作者节点、时间轴视图还没做。

### 9.1 节点与边

节点：论文（Work）、作者、概念（方法 / 任务 / 数据集 / 样本或物种 / 技术）、期刊会议、你的标签。

| 边 | 来源 | 成本 | 何时算 |
|---|---|---|---|
| 引用 cites | OpenAlex `referenced_works`（有标识符的论文）；没有的从深解析出的参考文献表按 DOI/标题匹配 | 每篇一次 API 调用 | 元数据阶段 |
| 相似 similar | 作品级向量 kNN（k=10，余弦阈值） | 本地，免费 | 嵌入之后 |
| 共享概念 | 论文卡里的概念 → 归并后的概念节点 | 每篇一次 LLM | 后台、有预算 |
| 共同作者 | 元数据 | 免费 | 元数据阶段 |
| 类型化关系：延续 / 用了其方法 / 比较 / 结论矛盾 / 同一问题 | LLM 读两篇的论文卡并给出证据 | 每对一次 LLM | **只按需算**：同一聚类内、或你选中的几篇 |

### 9.2 论文卡（paper card）

每篇论文生成一次、缓存的结构化摘要，是分析、比较、图谱、Agent 回答的共同底座：

```json
{"question": "研究什么问题", "approach": "方法", "materials": "数据/样本/体系",
 "findings": ["主要结论…"], "limitations": ["…"], "concepts": [{"name": "…", "kind": "method|task|dataset|organism|technique|other"}],
 "evidence_pages": {"findings[0]": [4, 5]}}
```

缓存键 = (Blob SHA, 模型, 提示词版本)，换模型或改提示词才重算。2000 篇 × 约 8k 输入 token ≈ 1600 万 token：在 DeepSeek 上是小钱，在订阅套餐上会占额度，所以默认后台慢慢生成、可设每日上限，你点开某篇或 Agent 用到某篇时优先生成。

### 9.3 概念归并与主题

- 概念归并：向量相近的概念聚成候选组，交 LLM 判断是否同义并选规范名（不写同义词表）。你可以手动合并/拆分。
- 研究主题：在「引用 + 相似」图上跑社区发现（Leiden），每个社区由 LLM 起名，作为「主题」虚拟集合出现在侧边栏，随新论文加入自动更新。

### 9.4 图谱视图

- 以某篇论文为中心的 1–2 跳邻居（默认视图，最常用）
- 主题全景：社区着色，节点大小 = 被引数或库内连接度
- 时间轴：某主题下论文按年份排开，引用边连起来看脉络
- 内存里用 `petgraph` 做算法，存储仍在 SQLite；可导出 GraphML / JSON。

### 9.5 学科与子领域（侧栏论文树）

流水线阶段 `fields`（`graph` 之后；命令行 `paperca classify-fields`），代码 `crates/core/src/fields.rs`，存储 `crates/store/src/fields.rs`，迁移 12 的 `work_fields`（每篇一行：`discipline`、`subfield`、模型和提示词版本）。

每篇一次 `bulk` 模型调用，读标题、年份、期刊和摘要（没有摘要就用正文开头），写出 `{discipline, subfield}`。一级学科必须从代码里的封闭清单里原样选一个（数学、物理学、化学、生物学、计算机科学……、其他）；代码只接受清单里的字符串，不按关键词归类。子领域由模型用中文自由命名。提示词带上库里已有的子领域名，能对上就复用那个写法；全部标完后，再问一次模型哪些名字是同一个子领域，只接受已有名字之间的合并。按模型和提示词版本（`fields-v1`）缓存，换了就重做。界面命令 `work_fields` 把已有分类交给侧栏；还没有的作品归到「未分类」。

侧栏可以收成一条窄轨（按钮或 ⌘\），开关记在窗口状态里。论文树按年 → 一级学科 → 子领域 → 标题展开，每一层都能折叠，带篇数。筛选标题或作者时，空的层不显示，有命中的层全部展开。

---

## 10. Agent（Rust 手写 ReAct）

界面右侧的「助手」就是这个 agent：在论文库首页和每个论文标签页里都能打开，是同一段对话。它不预先把论文塞进提示词，而是拿着工具自己去查、去读，再回答。接口契约见 `docs/m4-agent.md`。

### 10.1 循环

用供应商原生的 tool calling 实现 ReAct（思考 → 调工具 → 看结果 → 再思考）：

```text
messages = [system, ...history, user(问题 + 当前界面上下文)]
for step in 1..=MAX_STEPS:                         # 默认 12
    resp = llm.chat_stream(messages, tools)        # 思考、正文逐字推给前端
    messages.push(assistant(resp.text, resp.tool_calls, resp.reasoning))   # reasoning 原样保留，下一轮照发
    if resp.tool_calls is empty: break             # 最终回答
    results = run_all(resp.tool_calls)             # 只读工具并发执行，每个结果截断到 16k 字符
    messages.push(tool_result(...) for each)
    if chars(messages) > BUDGET: compact(messages)  # 最早的工具结果换成一行「已省略：读过 X 第 3–5 页」
else: 强制再要一次不带工具的回答（「步数用完，根据已有信息作答」）
```

- **当前界面上下文**随每条用户消息附上，是一小段 JSON：在看首页还是某篇论文、哪篇、第几页、共几页、开着哪些标签页、首页选中的论文和搜索词。agent 据此理解「这一页」「这篇」「刚才那两篇」指什么，需要原文时自己调 `read_pages`。
- **会话**：在应用进程里按 `session_id` 保存完整消息（含工具结果和 reasoning），「新对话」清空。落盘到 SQLite 是下一步（要加迁移）。
- **取消**：前端可随时停止，循环在下一个事件处退出，已生成的内容保留。
- **记账**：每一步模型调用都写 `llm_calls`，用途 `agent`。

### 10.2 工具（第一版：只读 + 一个界面动作）

| 工具 | 参数 | 返回 |
|---|---|---|
| `search_library` | `query`, `year_from?`, `year_to?`, `limit?`（≤20） | 关键词检索（标题、作者、摘要、全文，中英文都行）：`paper_id`、标题、作者、年份、期刊、摘要片段 |
| `list_papers` | `sort`（added/year/title）, `offset?`, `limit?`（≤50） | 浏览论文库 |
| `get_paper` | `paper_id` | 元数据、摘要、DOI/arXiv、页数 |
| `read_pages` | `paper_id`, `from`, `to`（一次最多 6 页） | 这些页的文字，按「=== 第 n 页 ===」分隔 |
| `view_pages` | `paper_id`, `pages`（≤4 页）, `sha?` | 把这几页画成图片给模型看（图、曲线、显微照片、表格），文字用 `read_pages` |
| `find_in_paper` | `paper_id`, `query`, `limit?`（≤8） | 在一篇论文里按词找段落：页码 + 前后各约 300 字 |
| `open_paper` | `paper_id`, `page?` | 在界面上打开这篇（新标签页或切过去）并跳到该页 |

- 原文来自流水线缓存的逐页文本 `parsed/<sha256>/pages.jsonl`；没有缓存时现场提取并写入缓存。扫描件的页用的是 OCR 文本（7.3.1，最多 80 页）；OCR 也读不出字时，工具如实说「这篇没有文字层」。
- 页码一律是 PDF 的第几页（从 1 开始），不是期刊上印的页码。
- **`view_pages`（看图）**：用阅读器同一套页面渲染（macOS CoreGraphics、Windows 用 Windows.Data.Pdf，其余平台报「画不出」），长边 1600 像素的 PNG，超过约 1.5 MB（照片多的页）就按 80% 缩小重画，最小到 800 像素；`sha` 在一篇有多个 PDF 文件时选其中一个，默认主文件。图怎么交给模型看取决于后端：
  - 内置助手（OpenAI 格式）：`tool` 消息不能带图，所以工具结果只写「已画成图片，依次附在后面」，同一步所有工具结果之后紧跟一条 `UserImages` 用户消息（`image_url` 的 base64 data URL，文字写明依次是哪篇哪页），图片文件存在 `<data>/assistant/images/`，对话里只存路径。供应商注册表里 `image_input = "no"` 的（如 DeepSeek），工具不渲染，直接返回「当前模型不能看图，改用 `read_pages`」。这类消息开头是「【查看页面】」，界面的对话记录和「删除这一问」不把它当作用户的提问。为了不让旧图一直占着 token：新一轮开始时，之前所有页面图都换成一条只剩标签的文字说明（「较早看过的页面图片已省略：…需要再看就重新调用 view_pages」），同一轮里也只保留最新的 8 张；换的只是发给模型的内存历史，磁盘上存的原消息不动，下一轮开始时同样会被换掉。
  - Codex / Grok（MCP）：`tools/call` 的结果是一个文本块加每页一个 `{"type":"image","data":<base64>,"mimeType":"image/png"}` 内容块；应用没开时由 MCP 服务器自己渲染，开着时经应用通道转发（图片用 base64 放在回复 JSON 里）。
- 没有删除、移动、改元数据、联网、执行命令的工具。写操作（改元数据、打标签、归集合）以后加，逐个弹窗确认。
- 图谱类工具（`related_papers`、`graph_query`）等 M5 有了图谱再加；语义检索等 M3 有了向量再并进 `search_library`。

### 10.3 回答格式

- 引用写成 `[[paper:ID#p5]]`（`#p5` 可省），前端渲染成可点的小标签，点开到对应论文的对应页；不写编号以外的链接。
- 系统提示要求：先查再答，论断带页码引用，资料里没有就直说，用中文纯文本（列表可以用「1.」「-」，不用粗体等 Markdown 符号）。

### 10.4 典型任务

- **这一页在讲什么 / 这个公式什么意思**：上下文给了当前页 → `read_pages` 读这一页（必要时连前后页）→ 解释并引用。
- **找文献**：「库里有哪些做亚断层平均的论文，2020 年以后」→ 多次改写查询 `search_library` → `get_paper` 看摘要筛选 → 列表，每篇一句理由，带引用标签。
- **分析一篇**：`get_paper` → `find_in_paper` 找方法、结果段 → `read_pages` 读关键页 → 结构化解读。
- **比较一类**：检索出几篇 → 每篇读摘要和方法页 → 对比。
- **带我去看**：「打开那篇讲 cryoDRGN 的，到方法部分」→ 检索 → `find_in_paper` 定位 → `open_paper`。

### 10.5 护栏与预算

最大步数 12，单步工具结果 16k 字符，消息总量超过约 200k 字符时压缩旧的工具结果；同一步内的工具并发执行；工具出错时把错误文字作为结果交回模型，不中断对话。

### 10.6 外部助手与内置浏览器（2026-10-28）

- 助手可以换成本机的 Codex 或 Grok Build 命令行来回答：只读运行在我们自己的工作目录里，论文库以 MCP 服务器（`paperca-app mcp`）和 `paperca-library` skill 的形式提供给它们；对话一直由开始时选的那个回答。用户点「装到 Codex / Grok」时，才把同样的 skill 和 MCP 服务器装进他自己的 Codex / Grok 设置。细节见 `docs/m4-agent.md`。
- 标签页有两种：论文和网页。助手是右下角圆按钮打开的小聊天窗（网页标签上从浏览器工具栏的按钮打开，网页会让出它的位置，因为原生网页盖不住），拖左上角、左边、上边调大小。窗口里每个对话是一个小标签，「+」新建，关闭标签就是删除那个对话（先确认）；在论文标签上打开时是那篇论文自己的一组对话，其余地方是全局的一组。回答按 Markdown 和 LaTeX 渲染，回车发送、⌘回车换行。输入框能粘贴或拖入图片（缩到长边 1600 像素内，一条最多 6 张），随消息发给回答的助手：内置助手用 `image_url`（供应商注册表里 `image_input = "no"` 的，如 DeepSeek，直接报错），Codex 用 `localImage` 项，Grok 用 `--prompt-json` 的图片块；图片存在 `<data>/assistant/images/`，对话里只存路径。
- 顶部标签最多 10 个（论文库首页不算），再开新的就关掉最久没用的那个。图谱可以拖背景平移、滚轮或捏合缩放，右下角有放大、缩小、「适合窗口」。
- 「未识别」里的文件可以在应用里读，也可以点「是论文 / 是书 / 不是论文」：判定记在 `decisions`（`kind = user_verdict`），重新扫描也不再问；是论文 / 是书的文件立刻单独跑一遍流程（查元数据，查不到就交给 bulk 模型读），可以撤销。
- 打开的标签页、侧栏宽度、选的助手存在数据库的设置里（`ui_state_get/set`），重启后恢复；WebKit 的 localStorage 退出时会丢最近的写入，所以不用它。
- 内置浏览器：每个网页标签页是主窗口里的一个子 webview，盖在标签页内容区上；用一个独立且持久的网站数据存储，登录状态会保留。新窗口链接开成新标签页。论文详情有「打开论文网页」（DOI → arXiv → PMC → PubMed），PDF 里的链接和助手回答里的网址也在内置浏览器里打开。
- 助手可以上网检索学术文献（`search_online`：Semantic Scholar、OpenAlex、PubMed、IEEE Xplore、ScienceDirect，按 DOI 合并），列出下载地址（开放获取 PDF 在前），库里已有的会标出来；点链接在内置浏览器里打开，下载的 PDF 直接入库。Codex / Grok 通过 MCP 也能用。
- **设置窗口**（侧栏底部「设置」，首次向导只在第一次用）：模型（主模型、批量任务，各供应商的 key 保存/更换/删除；末尾「添加兼容 OpenAI 的供应商」，见 §11.3.1）、学术检索（Semantic Scholar、OpenAlex、PubMed、IEEE Xplore、ScienceDirect 的 key，每个能「测试」：用这个 key 搜一次，报篇数和耗时）、助手（本机找到的 Codex / Grok Build：路径、版本，Codex 最新版本查 npm 的 `@openai/codex`，Grok 用 `grok update --check --json`；旧了可以点「更新」跑它自己的更新命令；勾选的才出现在聊天的「由谁回答」里；装到 / 移出你自己的 Codex / Grok 也在这里）、论文库（目录、扫描范围、下载整理）、存储（各目录大小；只有网页缓存能在这里「清空」，二次确认，远程浏览器看不到）。key 只写进 `.env`，界面拿不回来。
- 浏览器里看过的网页和在线 PDF 会自动存进临时区 `<data>/web-cache/`（不进论文库），前台那一页记在 `current.json`，助手用 `read_web_page` 读。临时区有上限：500 MB 和 30 天，两个条件任一超出就按最后使用时间（文件修改时间，页面到前台时刷新）从最久的删起，前台那一页不删；启动时查一次，之后每写入 50 MB 再查（`Library::sweep_web_cache` / `note_web_cache_write`，`crates/core/src/webpage.rs`）。各目录大小和「清空网页缓存」是仅有的两个存储命令（`storage_usage`、`clear_web_cache`），不在远程白名单里；models、parsed、数据库备份不提供删除接口。
- 浏览器里下载的 PDF 先落在 `<data>/browser-downloads/`，跑一遍识别流程（`Library::import_download`）：认出的作品移进论文库（库里已有就把这份放进废纸篓），认不出的移到 ~/Downloads。工具栏「加入论文库」把正在看的 PDF 加进库（临时区里已经有就不重新下载），加完自动在我们自己的阅读器里打开。阅读器默认是抓手（拖动页面），顶部可以切到选择文字或框选翻译：在页面上拉一个框，框里的文字（取 PDF 文字层；扫描件没有文字层，就用 Vision 只识别这个框，`paperca_pdf::ocr_region`）交给批量任务模型（没选就用主模型）译成中文，译文流式显示在框下，可复制、可展开原文。译完就和文件一起存进 `translations` 表（文件 sha、页、框的位置、原文、译文、模型），以后打开这份 PDF，页面右边缘和框顶齐平的地方有个「译」字小圆标，点开直接看存下的译文，也可以删除。

---

## 11. LLM 供应商

### 11.1 三家现状（2026-10-27 核对）

| | DeepSeek | MiniMax M Plan | OpenCode Go |
|---|---|---|---|
| 计费 | 按量；北京时间工作日 9–12、14–18 点价格翻倍 | 订阅（原 Coding Plan → Token Plan → 现名 M Plan，分 Go/Explore/Build 三档）；5 小时窗口 + 周窗口 | 订阅 $10/月；每个模型有月度美元额度，5 小时窗口 = 月额度 20%，周窗口 = 50% |
| 地址 | `https://api.deepseek.com`（OpenAI 格式）<br>`…/anthropic`（Anthropic 格式） | 国内 `https://api.minimax.cn/v1`、`…/anthropic`<br>国际 `https://api.minimax.io/v1`、`…/anthropic`<br>官方推荐 Anthropic 格式（有 prompt cache） | `https://opencode.ai/inference/go/` 下按协议分路径：`openai/v1/chat/completions`、`anthropic/v1/messages`、`openai/v1/responses` |
| 模型 | `deepseek-flash`（V4.1-Flash）、`deepseek-v4-pro`；都是 1M 上下文、默认开思考 | `MiniMax-M3.1-Flash`（1M 上下文，思考一直开、关不掉） | glm-5.x、kimi-k3、deepseek-v4.x、minimax-m3.x、qwen3.8 等；**协议随模型而定**，有的只走 Anthropic 格式 |
| 列模型 | `GET /models`，带上下文长度等元数据 | `GET /v1/models`（订阅 key 能否调用未核实） | `GET …/v1/models` |
| Key | `sk-…` | 订阅 key 以 `sk-cp-` 开头，和按量 key 不通用 | 控制台 key |
| 必须处理的怪癖 | 请求带 tools 时，**每一轮**都要把 `reasoning_content` 原样传回，否则 400；SSE 里夹着 `: keep-alive` 注释行；思考模式下 `temperature` 无效、`tool_choice=required` 报 400 | 交错思考必须原样回传（OpenAI 格式回传 `reasoning_content`，Anthropic 格式回传整个 content 含 thinking block）；思考 token 算进 `max_tokens`，设小了会返回空内容；采样参数被忽略 | 要求带自定义 User-Agent 和稳定的 `x-opencode-session` 头；推理回传规则跟随上游模型 |
| 第三方应用里能不能用 | 能，按量 API | 能用于个人交互式场景；FAQ 说生产用途应走按量付费 | **灰区**：文档说可以「from other clients」，但 Go 定位是「OpenCode 及类似的编程 agent」，流量有风控 |

### 11.2 对设计的影响

1. **模型分角色。** 设置里分别给三个角色选供应商和模型：
   - `agent`：你交互提问时用，可以选任意一家；
   - `bulk`：后台批量任务（元数据兜底、论文卡、概念抽取），首次填完 key 后由你选；选了按量计费的 DeepSeek 时调度器把这类任务挪到非高峰时段，选了订阅 key 时按每日上限慢慢跑，避免触发风控或耗光额度；
   - `local`：本地 llama.cpp（Metal），做分类等隐私敏感的小活。
2. **推理内容原样保存、原样回传。** 每条 assistant 消息带一个 `reasoning: Option<serde_json::Value>`，存的是供应商原始格式（`reasoning_content` 字符串或 thinking block 数组），中间不做任何清洗。这是三家里最容易踩的坑。
3. **不发采样参数。** 默认不发 `temperature` / `top_p`：三家要么无效要么忽略，还有代理会因此报错。`max_tokens` 要给够，因为思考 token 也算在里面。
4. **协议分步做。** MVP 只做 OpenAI Chat Completions，覆盖 DeepSeek、MiniMax 和 Go 的大部分模型；第二步加 Anthropic Messages（MiniMax 推荐，Go 的部分模型只支持它）；Responses 以后再说。

### 11.3 供应商注册表是数据，不是代码

内置一份 `providers.toml`，以后加供应商主要是加一段配置；另有「自定义 OpenAI 兼容」入口填任意 base URL：

```toml
[[provider]]
id = "deepseek"
name = "DeepSeek"
models_endpoint = "https://api.deepseek.com/models"
endpoints = [
  { protocol = "openai_chat", base_url = "https://api.deepseek.com" },
  { protocol = "anthropic_messages", base_url = "https://api.deepseek.com/anthropic" },
]
quirks = { reasoning_passback = "always_with_tools", sse_comment_lines = true }
billing = { kind = "metered", peak_hours_cn = ["09:00-12:00", "14:00-18:00"] }

[[provider]]
id = "minimax-cn"
name = "MiniMax M Plan（国内）"
key_hint = "sk-cp-"
endpoints = [
  { protocol = "anthropic_messages", base_url = "https://api.minimax.cn/anthropic" },
  { protocol = "openai_chat", base_url = "https://api.minimax.cn/v1" },
]
quirks = { reasoning_passback = "always", thinking_always_on = true, max_tokens_includes_thinking = true }
billing = { kind = "subscription", windows = ["5h", "7d"] }

[[provider]]
id = "opencode-go"
name = "OpenCode Go"
models_endpoint = "https://opencode.ai/inference/go/v1/models"
endpoints = [
  { protocol = "openai_chat", base_url = "https://opencode.ai/inference/go/openai/v1" },
  { protocol = "anthropic_messages", base_url = "https://opencode.ai/inference/go/anthropic/v1" },
]
headers = { "User-Agent" = "paperca/{version}", "x-opencode-session" = "{session_id}" }
billing = { kind = "subscription", windows = ["5h", "7d", "30d"] }
# 模型走哪种协议：优先读 /models 返回的信息，读不到再用随应用更新的默认表

[[provider]]
id = "local"
name = "本地（llama.cpp）"
endpoints = [{ protocol = "openai_chat", base_url = "http://127.0.0.1:18431/v1" }]   # 应用自己启停的 llama-server（Metal）
billing = { kind = "local" }
```

### 11.3.1 用户自己添加的 OpenAI 兼容供应商

设置 → 模型 →「供应商的 key」末尾的「添加兼容 OpenAI 的供应商」，可以加任意多个（自建网关、第三方中转）。

- **字段**：显示名、base URL（`/v1` 风格，结尾的 `/` 会去掉，只认 `http://` / `https://`）、API key、「需要 API key」勾选、图片输入（支持 / 不支持 / 不确定，即注册表的 `image_input`）、可选的模型列表。id 由程序生成，`custom-<8 位十六进制>`，用户不填。
- **存放**：除 key 外都在数据库表 `custom_providers`（迁移 014，只有 `crates/store` 写 SQL）；key 在 `.env` 的 `CUSTOM_<8 位大写十六进制>_API_KEY`（`env_var_name` 把 `-` 换成 `_`），不进数据库、日志、提交。
- **运行时**：`Core` 启动和每次保存 / 删除后把它们合进注册表（`Registry::set_custom`，内置 id 不可占用），之后和内置的完全一样：出现在 `list_providers`（带 `custom: true`）、角色分配、`list_models`、`test_connection`、`onboarding_state`，走同一个 OpenAI Chat 实现，不发 `temperature` / `top_p`，reasoning 载荷原样保留。填了模型列表的供应商 `list_models` 直接返回这份列表，不请求网络；没填就问 `GET {base}/models`。
- **表单**：「获取模型」`GET {base}/models` 把 id 填进列表，「测试连接」用列表第一个模型发最小请求，两者都用表单里当前的值（key 留空则用已保存的），保存前就能试，且不写任何东西、不记 `llm_calls`。编辑时 key 留空表示不改。
- **删除**：二次确认；任何模型角色（agent / bulk / local）还在用它就拒绝，要先给角色换别的模型；删除时一并删 `.env` 里的 key。
- **远程浏览器**：`list_custom_providers`、`save_custom_provider`、`delete_custom_provider`、`fetch_custom_models`、`probe_custom_provider` 都不在 `remote.rs` 的白名单里，远程端不显示添加入口；远程端仍能在模型选择里用这些供应商（`list_providers` / `list_models` / `test_connection` / `set_model_role` 照旧）。

### 11.4 `llm` crate 的接口

```rust
pub trait ChatProtocol: Send + Sync {
    fn stream(&self, ep: &Endpoint, key: &Secret, req: &ChatRequest)
        -> BoxStream<'static, Result<ChatEvent>>;
}
// 实现：OpenAiChat、AnthropicMessages（第二步）、OpenAiResponses（以后）

pub enum ChatEvent {
    ReasoningDelta(String), TextDelta(String),
    ToolCall { id: String, name: String, args: serde_json::Value },
    Done { usage: Usage, raw_reasoning: Option<serde_json::Value>, finish: FinishReason },
}
```

- SSE 解析要容忍注释行（`: keep-alive`）和开头的空行。
- 每次调用写 `llm_calls`：角色、用途、token、耗时、成败。订阅类供应商在本地按 5 小时 / 7 天滚动窗口记账，遇到 429 或额度错误就退避，并在界面上显示估计剩余量。
- 首次向导的「测试连接」：发一条最小请求（`max_tokens` 给 1024，照顾思考 token），同时调 `/models` 填充模型下拉框；列不出来时允许手填模型 ID。
- key 存 `.env` 文件（`<PROVIDER_ID>_API_KEY=…`），换供应商不丢旧 key。

---

## 12. 后台任务与资源调度

- **持久队列**：任务在 SQLite 里，键唯一（同一件事不会排两次），失败指数退避重试，超过次数进「失败」列表可手动重试。
- **资源池**：

  | 池 | 默认并发 | 说明 |
  |---|---|---|
  | io | 4 | 哈希、文本提取 |
  | cpu | 核数−2 | 分块、嵌入、图算法 |
  | ocr_local | Vision 2 页；VLM 1 | Vision OCR 全进程最多同时 2 页（`ocr` 阶段 2 个 blob 并行）；本机 VLM 占内存大，1 个 |
  | ocr_remote | 按网关 | 局域网 OCR 服务 在线时启用 |
  | net:<host> | 按主机限速 | Crossref、OpenAlex、arXiv 分别限速 |
  | llm:<provider> | 按供应商 | 并发上限 + 订阅窗口额度 |

- **优先级**：你在界面里点的 > 下载文件夹新论文 > 新发现的文件 > 历史回填。
- **省电**：用电池或系统温控告警时暂停本地 OCR/VLM；有「安静模式」开关。
- 进度通过事件推到前端「任务」面板，可暂停/恢复某类任务。

---

## 13. 界面

```
┌────────────┬──────────────────────────────────┬──────────────────────┐
│ 全部论文     │ [ 搜索：关键词 / ? 问 Agent        ] │ 标题                  │
│ 收件箱 (7)   │ ─────────────────────────────── │ 作者 · 年份 · 期刊      │
│ 最近添加     │ 标题           作者     年  期刊    │ [打开 PDF] [问 Agent]  │
│ 重复项 (12)  │ …              …       …   …      │ 摘要                  │
│ 主题 ▸       │ …                                 │ 论文卡                 │
│ 集合 ▸       │ （虚拟滚动，几千行不卡）            │ 相关论文（附理由）       │
│ 标签 ▸       │                                   │ 笔记                  │
│ 图谱         │                                   │ 元数据来源（可改、可锁）  │
│ Agent       │                                   │                      │
│ 任务 ● 3     │                                   │                      │
└────────────┴──────────────────────────────────┴──────────────────────┘
```

- **布局**：左侧栏始终不变：论文库各视图（全部论文 / 未识别 / 重复文件 / iCloud）加上按年份折叠的论文树（可按标题或作者筛选，点一下就在标签页里打开）。主区域顶上是一排标签页：第一个是「论文库」首页（列表 + 详情面板，不能关），后面是打开的论文。右上角「助手」按钮打开 agent 面板，首页和论文页里都是同一段对话。
- **打开 PDF**：列表每行有「打开」按钮（也可双击或回车），在应用内阅读器里打开；「用预览打开」交给系统默认程序。阅读器：
  - 每个论文标签页各自保留滚动位置和缩放；⌘W 关闭，⌘⇧[ / ⌘⇧] 切换，Esc 回首页。
  - 页面缩略图（可收起）；⌘/Ctrl + 滚轮、触控板捏合和缩放按钮都以视口中心为准缩放，⌘+ / ⌘− / ⌘0（适合宽度）。
  - PDF 里的网页和邮件链接交给默认浏览器（`open_url`，只收 `http(s):` 和 `mailto:`）。
- **首次启动向导**：选供应商 → 粘贴 key → 测试连接 → 选模型 → 选论文库目录 → 选扫描范围 → 下载文件夹整理（自动 / 确认 / 关）和检查频率 → 开始首次扫描。所有项以后都能在设置里改。
- **收件箱**：每条显示判断理由、将要移动到的路径，可批量确认。
- **元数据编辑**：每个字段旁边显示来源徽章（Crossref / LLM / 你），改过的自动锁定。

---

## 14. 隐私与安全

- API key 存在应用数据目录的 `.env` 里，权限 600，只有你的账户能读；不进仓库，不写日志。代价是明文落盘（备份、Time Machine 里也会有），换来开发期不反复弹钥匙串授权。
- 发往云端的内容最小化：分类默认本地；元数据抽取只发前两页文本；分析才发需要的分块。设置里能看到每类任务发了多少、发给了谁（`llm_calls`）。「仅本地」模式下只用本地模型，Agent 能力相应降级。
- Tauri 权限最小化：文件访问范围只含论文库和扫描根目录；前端 CSP 严格；无遥测。
- 文件安全：见原则 4。

---

## 15. 路线图

| 里程碑 | 内容 | 完成标准 |
|---|---|---|
| **M0 骨架** | workspace、Tauri 壳、SQLite 迁移、设置、首次向导（供应商测试连接）、CLI | 能选供应商并跑通一次对话 |
| **M1 能用的库** | 扫描 + 哈希 + 完全重复、文本层提取、标识符 + Crossref/OpenAlex 元数据、论文列表、打开 PDF、关键词搜索 | 你的 2200 个 PDF 扫完，有 DOI 的论文元数据正确，能搜能开 |
| **M2 自动整理** | LLM 分类、按目录询问、收件箱、下载文件夹监听 + 定时检查 + 移动日志 + 撤销、菜单栏常驻 + 自启、Zotero 导入 | 下载一篇论文，一分钟内自动进论文库并能撤销；收据不被碰 |
| **M3 解析与语义检索** | 改造后的解析器 + 本地 OCR 后端 + 局域网 OCR 服务 后端、分块、嵌入、混合检索、LLM 元数据兜底、作品级合并 | 扫描件能搜到正文；中文论文元数据齐 |
| **M4 Agent** | ReAct 循环、工具、对话界面、引用跳页、论文卡、单篇/多篇分析 | 能回答「这一类论文的方法对比」并给出可点的页码引用 |
| **M5 图谱** | 引用边、相似边、概念归并、主题社区、图谱视图 | 打开一篇论文能看到它在库里的引用/相似网络和所属主题 |
| **M6 打磨** | 应用内阅读器、备份恢复、性能、自动更新 | — |

每个里程碑都能独立使用，M1 结束时就已经比「全扔在 Downloads 里」好用。

### 测试

- **样本集**：`fixtures/` 放约 30 份有代表性的 PDF（有文本层的期刊论文、bioRxiv 预印本、扫描件、中文期刊论文、学位论文、多栏带公式的、规则书、收据），每份配一份人工核对过的期望结果（是否论文、元数据）。只放能公开分发的；你的私人文件只在本机跑，不进仓库。
- **按阶段测**：`pdf`、`meta`、`organize` 各自对样本集跑黄金结果比对；`organize` 的移动、崩溃恢复、撤销在临时目录里测。
- **LLM 不进单元测试**：用录制回放的假供应商；真实供应商只在手动的冒烟测试里跑。
- **CLI 跑全流程**：`paperca-cli scan --root fixtures/ && paperca-cli search …` 不开界面就能端到端验证。

---

## 16. 风险

| 风险 | 应对 |
|---|---|
| 分类误判把非论文搬走 | 只搬高置信度的；所有移动可撤销；默认先用「确认模式」跑一周再切自动 |
| 订阅套餐额度被批量任务吃光 | 批量任务和 Agent 分开配模型；每日上限；额度窗口感知 |
| 本地 VLM 太慢 | 只按需用；局域网 OCR 服务 在线时甩过去；文本层优先 |
| 磁盘只剩 82 GB | 不复制别处的 PDF；缓存只存文本；设置里显示缓存大小，可一键清 |
| 中文论文元数据缺失 | LLM 从首页抽取 + 你校正后锁定 |
| 外部 API 限流 | 按主机限速、缓存、礼貌池 |

---

## 17. 决定记录

2026-10-27 你定下来的：

| # | 决定 | 结论 |
|---|---|---|
| 1 | 论文库位置和命名 | 默认 `~/Papers`，`{year}/{FirstAuthor}{year}-{short_title}.pdf`（首次向导里可改） |
| 2 | 下载文件夹整理方式 | **确认模式先跑一周**，再切自动；实时监听 + 每小时检查 |
| 3 | 别处的论文 | 原地索引，不搬；Zotero 的永远不搬 |
| 4 | 没有 DOI 的未知文件怎么判断 | 先用本地「类 Jev」小模型（Qwen 改造的封闭集判别器，只输出概率不生成文字）；判不出的（拿不准）交给云端 bulk 模型读前两页再定（2026-10-28 起，见决定 13），只凭文件名判的仍留给你。方案见 6.3.1 |
| 10 | 本地推理运行时 | **不用 Ollama 和 Docker**，用 llama.cpp（Metal）和 MLX |
| 11 | API key 存哪 | **`.env` 文件**（应用数据目录，权限 600），不用钥匙串 |
| 5 | 后台批量任务用哪个 key | **首次填完 key 后由你自己选**：`agent` 和 `bulk` 两个角色分别选供应商和模型，向导里不预设 |
| 6 | 局域网 OCR 服务 在线时交给它深解析 | 是 |
| 7 | 平台 | 先只做 macOS，接口留抽象；2026-10-29 起 Windows 也能构建和运行（第 18 节） |
| 8 | Zotero | 只读导入元数据、标签、集合 |
| 9 | 临时目录 | **直接忽略**：测试临时目录、构建产物、日志目录不扫描（默认排除规则见 6.1），有些测试文件很大 |
| 12 | 开发版签名 | macOS 可通过 `APPLE_SIGNING_IDENTITY` 指定稳定的本地开发证书，保留重复构建间的文件夹权限。 |
| 13 | 无 DOI 论文的元数据抽取送哪 | **`bulk` 角色的云端模型**（OpenCode Go `deepseek-v4.1-flash`），送本地判别器判为论文的文件，以及从首页判为「拿不准」的文件，的文件名和前两页（≤ 6000 字符）。拿不准的原先不送（可能是合同、发票这类私人文件）；2026-10-28 用户决定放开（`UNSURE_MIN_P = Some(0.0)`），因为本地小模型对很多明显的论文也会五五开，留在「拿不准」就再也没人看。代价是拿不准的私人文件前两页也会发给 bulk 模型。大模型说的标题必须印在文中才建 Work；说「不是论文」的直接记为不是论文（`decided_by = "llm"`）。细节见 6.5.1 |

开发用的 OpenCode Go key 存在 `~/Library/Application Support/paperca/.env`（`OPENCODE_GO_API_KEY`，权限 600），不进仓库；钥匙串里早先那份副本没删。2026-10-27 实测：`https://opencode.ai/inference/go/v1/models` 能列出 38 个模型，`openai/v1/chat/completions` 调 `deepseek-v4.1-flash` 正常，返回里带 `reasoning_content`，`usage.opencode.allowance` 给出本次消耗的额度，可直接用于额度记账。

---

## 18. Windows（2026-10-29）

同一套代码在 Windows 10/11（x64，MSVC）上构建运行，平台差异用 `#[cfg]` 分在各 crate 里，平台无关的逻辑不复制。在测试机（Windows 11、RTX 5080、WebView2 156）上实测过扫描、阅读、OCR、助手、内置浏览器加入论文库。

| 方面 | macOS | Windows |
|---|---|---|
| 数据目录 | `~/Library/Application Support/paperca/` | `%APPDATA%\paperca\`（`dirs::data_dir()`）；`.env` 靠用户目录的 ACL 保护，没有 0600 |
| 主目录 / 下载 | `$HOME`、`~/Downloads` | 用户目录、Downloads 已知文件夹（可能被移到别的盘） |
| 发现 PDF | Spotlight，失败时遍历 | 遍历；默认排除 `AppData`、`C:\Windows`、`Program Files`、`ProgramData`、`$Recycle.Bin` |
| 文件身份 | dev + inode | 卷序列号 + 文件索引（只按属性打开，不触发云端下载） |
| 云端占位 | iCloud `SF_DATALESS`，有「iCloud 未下载」视图 | OneDrive 占位（`RECALL_ON_DATA_ACCESS` 等属性）同样不读、不下载；没有下载视图，界面隐藏 iCloud |
| 下载来源 | `kMDItemWhereFroms` xattr | `Zone.Identifier` 数据流的 `HostUrl` / `ReferrerUrl` |
| 复制 / 独占改名 | `copyfile(3)`、`renamex_np(RENAME_EXCL)` | `CopyFileExW`（带数据流）、`MoveFileExW` 不替换；目录不 fsync，文件经可写句柄 flush |
| 废纸篓 | `NSFileManager trashItemAtURL` | 回收站（`SHFileOperationW` 带撤销），从 `$I` 记录找到 `$R` 文件，撤销时放回并删掉 `$I` |
| 页面渲染 / OCR | CoreGraphics + Vision（神经引擎） | Windows.Data.Pdf（Direct2D，走 GPU）+ Windows.Media.Ocr（CPU）；见下 |
| 应用通道 | `<data>/app.sock` Unix socket | 命名管道 `\\.\pipe\paperca-<数据目录的 FNV 哈希>` |
| 内置浏览器 | WKWebView 子视图，`data_store_identifier`、Safari UA、量 safe area、下边圆角 | WebView2 子 webview，独立的用户数据目录 `<data>/browser-webview2`、Edge 自己的 UA；标题栏在非客户区，不用偏移；没有圆角 |
| 阅读器取 PDF | `paper://localhost/<sha>` | `http://paper.localhost/<sha>`（WebView2 的自定义协议形式） |
| 打开 / 显示文件 | `open`、`open -R` | `ShellExecuteW`、`explorer /select,` |
| 本地判别器 | MinerU 自带的 Metal 版 llama-server，`-ngl 99` | `<data>/llama.cpp/llama-server.exe` 或 PATH；用 Vulkan / CUDA 版才在 GPU 上，`-ngl 99` 不变；孤儿进程用 tasklist / taskkill 清；见下 |
| Codex / Grok | `~/.local/bin`、npm、Homebrew 里找 `codex`、`grok` | PATH 和 `%APPDATA%\npm` 里找 `.exe` / `.cmd`；子进程都不弹控制台窗口 |
| HTTP 代理 | 不读系统代理 | 读系统代理（reqwest `system-proxy`，只对 Windows 打开） |
| 签名 | 可指定本地开发证书 | 不签名 |

- **Windows OCR 的识别器只认一种语言**，没有自动检测也没有置信度：中文识别器把英文斜体、数字认成形近汉字，英文识别器读中文页只剩数字。所以每页用装好的每个识别器（`en-US`、`zh-Hans-CN`）都读一遍，取识别出的文字框覆盖面积明显更大的那份（后一种语言要大 1.3 倍才算赢）。识别器只读正立的字：整页读出来像一列零散单字时再转 90°、270° 各读一次。倒过来（180°）的页面会读成乱码而且分辨不出来，**不纠正**。版本串 `winocr-2:en-US+zh-Hans-CN:cover:bgra2000`，实测热态约 0.6 秒一页。
- **本地判别器**：应用不带 llama.cpp，要把官方 release 的 `llama-<build>-bin-win-vulkan-x64.zip`（约 37 MB，只需 NVIDIA / AMD 驱动自带的 Vulkan）解压到 `<data>\llama.cpp\`；CUDA 版要另外的 cudart 包，大十倍，没必要。GGUF 照旧从 Mac 复制或首次启动时校验。2026-10-29 测试机（RTX 5080，b11988 Vulkan）实测：`crates/chooser` 的 live 测试 20 个用例的标签和 Mac（Metal）完全一样，置信度只差零点零几；冷启动约 14 s（载模型进显存），之后每次 50–90 ms（同一测试在 M1 Max 上 170–650 ms）。真实扫描里两份财务单据判为不是论文，三篇无编号的论文都判为期刊文章，其中两篇 p 落在 0.5 拿不准；live 测试里 Mac 也给出同样的 0.5，所以这是模型还没校准，不是平台差异。
- **WinRT 的线程**：每页在短命线程上跑，进程用 `CoIncrementMTAUsage` 一直保住 MTA；不然最后一个 MTA 线程退出后，windows crate 缓存的激活工厂会悬空，下一次调用访问冲突。
- **创建 webview 的命令必须是 async**：Tauri 的同步命令跑在主线程上，在 Windows 上从那里创建子 webview 会死锁，之后所有命令都不返回（`browser_open`）。
- 构建：`cargo build --release -p paperca-app --features tauri/custom-protocol`（前端先在 `ui/` 里 `pnpm run build`），得到单个 `paperca-app.exe`，依赖系统自带的 WebView2 运行时；
- 安装包：在 Windows 的项目根目录运行 `cargo tauri build --bundles nsis`。
