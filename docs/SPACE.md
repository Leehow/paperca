# 存储布局

应用数据目录位于 macOS 的 `~/Library/Application Support/paperca` 或 Windows 的 `%APPDATA%\paperca`。

| 文件或目录 | 内容 |
|---|---|
| `paperca.db` | 论文库记录和用户设置 |
| `models/` | 本地分类和嵌入模型 |
| `parsed/` | PDF 解析结果 |
| `figures/` | 阅读过的 PDF 的图像缓存。论文记录移除后，后台会清理对应的孤立条目 |
| `index/` | 可重建的全文索引 |
| `web-cache/` | 内置浏览器缓存。启动和写入时按容量与使用时间清理，设置页也可手动清空 |

也可在设置的「存储」页查看各目录的大小。数据库和论文文件应独立备份。
