// The browser build's connection line: shown only while the Mac cannot be reached.

import { useEffect, useState } from "react";
import { watchLink, type Link } from "./remote";

const TEXT: Record<Exclude<Link, "open">, string> = {
  connecting: "正在连接 Mac 上的 Paperca…",
  closed: "和 Mac 的连接断了，正在重连…",
  host_offline: "Mac 上的 Paperca 现在不在线（没开、在睡眠，或远程访问关了）。",
  unpaired: "配对过期了：在 Mac 的 Paperca「设置 › 远程访问」里复制链接，再打开一次。",
  replaced: "这个论文库已经在另一个浏览器窗口里打开了。",
};

export function RemoteBanner() {
  const [link, setLink] = useState<Link>("connecting");
  useEffect(() => watchLink(setLink), []);
  if (link === "open") return null;
  return (
    <div className={`remote-banner ${link === "connecting" || link === "closed" ? "" : "bad"}`} role="status">
      {TEXT[link]}
      {link === "replaced" && <button className="link small" onClick={() => location.reload()}>在这里继续</button>}
    </div>
  );
}
