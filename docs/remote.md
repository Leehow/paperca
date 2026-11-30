# 远程使用

在别的电脑或手机的浏览器里使用这台 Mac 上的 Paperca：搜索、阅读论文、问助手。远程访问需要单独部署兼容 PipiUI Host API v2 的中继。

## 怎么连

```
浏览器 ──https/wss──▶ nginx (paper.example.org) ──▶ 中继 :8788 ◀──wss── Mac 上的 Paperca
         /pair/<房间>#<密钥>  → Cookie                       /relay/host（App 主动连出）
         /  → 页面（ui/dist-remote）
         /ws → JSON 帧
```

- **Mac 不开端口**。App 主动连 `wss://<中继>/relay/host`，首帧是 `{v:2, type:"hello", roomID, hostToken, pairSecretHash}`。中继只拿到 token 和密钥的 SHA-256。
- **配对**：链接是 `https://<中继>/pair/<roomID>#<密钥>`，密钥在 `#` 后面，不进服务器日志。浏览器打开后，页面把密钥 POST 给中继比对，换来一个 `HttpOnly; Secure; SameSite=Strict` 的 Cookie，最长一天。同一时间只有一个浏览器在用，新的会顶掉旧的。中继只把页面和 `/ws` 给持有这个 Cookie 的浏览器。
- **房间身份**存在数据目录的 `remote.json`（0600），和 `.env` 放在一起。「换一个新链接」会生成新房间，并让中继作废旧房间，旧链接和用它配过对的浏览器都不能再用。Mac 离线超过一天，中继会忘掉这个房间；App 下次连上时发现被拒，会自动换新房间，这时要去设置页复制新链接。
- **帧**（中继原样转发；方向固定，浏览器 → App 只能是 request）：

  | 方向 | 帧 |
  |---|---|
  | 浏览器 → App | `{protocolVersion:2, type:"request", id, cmd, args}` |
  | App → 浏览器 | `{…, type:"response", id, ok:true, result}` 或 `{…, ok:false, error}` |
  | App → 浏览器 | `{…, type:"event", event, payload}`：应用事件 |
  | App → 浏览器 | `{…, type:"event", call:<请求 id>, payload}`：该请求的 Channel 消息（流式回答） |

  中继的限额：请求 8 MiB，响应 32 MiB（App 只发 24 MiB 以下的帧，超了就把这个请求改回成错误），每秒 600 帧。扫描进度事件最多每 200 ms 发一次（取最新一条）。

## 代码在哪

| 位置 | 作用 |
|---|---|
| `crates/remote` | 中继客户端：房间身份、拨号与重连、hello/ready/ping、请求分发、过期换房间 |
| `src-tauri/src/remote.rs` | **白名单**：浏览器能调哪些命令；应用事件转发；`paper_chunk`（按段读 PDF，base64）；设置页命令 `remote_*` |
| `ui/src/remote.ts` | 浏览器端传输：`/ws`、请求与 Channel、重连、`remotePaperBytes` |
| `ui/src/api.ts` | `isRemote` 时 invoke / Channel / listen 走 `remote.ts`；窗口状态存在浏览器的 localStorage；`openUrl` 在浏览器开新标签 |
| `ui/vite.config.ts` | `--mode remote` → `ui/dist-remote/`；pdf.js 的 worker 改名成 `.js`（中继不认识 `.mjs`） |
| 设置 ›「远程访问」 | 开关、中继地址、复制/显示链接、换新链接 |
| `deploy/paperca-relay/` | 服务器上的 env、systemd 单元、nginx 配置 |

## 远程做不了的（故意不放进白名单）

- 原生对话框和访达：选文件夹、选图片（远程改成在浏览器里选图，传 base64）、拖入文件路径、用预览打开、在访达中显示、打开系统设置。
- 内置浏览器（Mac 窗口里的原生子 webview）：远程时链接在你自己的浏览器里开新标签，也就没有「识别已入库论文 / 下载入库」。
- 写 key、改论文库目录和扫描范围、首次设置向导、下载 iCloud 文件、更新或安装 Codex / Grok、把 skill 装进它们。
- 其余没列进 `dispatch` 的命令一律拒绝，提示「请在 Mac 上操作」。

## 安全

- 白名单在 Mac 端执行：就算中继被攻破，也只能调白名单里的命令。key 的值从来不返回，远程只能看到哪些供应商存了 key。
- TLS 在中继的 nginx 上解开，中继进程能看到经过的内容（论文、回答）。和 PipiUI 一样，没有做端到端加密。
- 助手的权限和本机一样：Codex / Grok 在只读沙箱里跑，库工具也是只读的。

## 部署示例

下文的 `paper.example.org` 是示例域名，部署时请替换成自己的域名，包括 nginx 和环境变量中的配置。

1. DNS：添加 A 或 AAAA 记录，将自己的域名指向中继服务器。
2. 程序：`/opt/paperca-relay` 放 `/opt/pipiui-relay` 的 `package.json`、`dist`、`node_modules`；不和 PipiUI 共用目录，升级其中一个不会影响另一个。
3. 页面：本机 `cd ui && corepack pnpm run build:remote`，然后把 `ui/dist-remote/` rsync 到 `/opt/paperca-relay/browser-ui/`。
4. `deploy/paperca-relay/paperca-relay.env` → `/etc/paperca-relay.env`；`paperca-relay.service` → `/etc/systemd/system/`；建系统用户 `paperca-relay`，`systemctl enable --now paperca-relay`。
5. `paperca-relay.nginx` → `/etc/nginx/sites-available/paperca-relay`，在 `sites-enabled` 建链接，`nginx -t && systemctl reload nginx`，然后 `certbot --nginx -d paper.example.org`。
6. Mac：设置 › 远程访问，中继填 `https://paper.example.org`，点「开启」，然后复制链接。

**更新页面**：只需要重复第 3 步，中继不用重启。App 端的协议改了，页面也要一起更新。

## 本机测试

照搬上面的部署，只是全在本机跑：用一份 `/opt/pipiui-relay` 的拷贝，设 `PIPIUI_PUBLIC_ORIGIN=https://localhost:8790`（中继只接受 https 源，本机明文监听），`PIPIUI_BROWSER_UI_DIR=ui/dist-remote`。测试用的 App 要和你平时用的那份隔开：

- 编译时用别的 identifier：`TAURI_CONFIG='{"identifier":"…test"}'`。否则单实例锁会把它直接交给正在运行的 Paperca。
- 运行时用一个临时的 `HOME`，放一份数据库拷贝。否则两个实例会抢同一个 `app.sock`。

`remote.json` 里的中继地址填 `http://localhost:8790`。`crates/remote/tests/relay.rs` 用一个假中继测了整个协议，平时跑 `cargo test -p paperca-remote` 就够了。
