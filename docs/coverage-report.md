# --shared 共享模式覆盖测试报告

日期：2026-12-14 | 版本：0.3.24（本地构建）| 测试机：macOS 13.6 / Ryzen 9 3950X / 32GB

## 结论

核心与扩展 LSP 方法、双客户端隔离、生命周期、异常路径均已实测通过；测试发现并修复 1 个真实缺陷（proxy 在 daemon 关闭后不退出，卡在 `up.join`）。剩余未覆盖项见文末。

## 测试矩阵

### 一、LSP 方法覆盖（A/B 两个 socket 客户端，A=voucher-engine，B=marketing-calculate-engine）

| 方法 | A | B | 备注 |
|---|---|---|---|
| textDocument/definition | OK | OK(B) | |
| textDocument/declaration | OK | | |
| textDocument/hover | OK | OK(B) | |
| textDocument/completion | OK | | |
| completionItem/resolve | OK | | |
| textDocument/signatureHelp | OK | | |
| textDocument/documentSymbol | OK | OK(B) | |
| textDocument/foldingRange | OK | | |
| textDocument/selectionRange | OK | | |
| textDocument/documentLink | OK | | |
| textDocument/semanticTokens/full|range|delta | OK | | |
| textDocument/inlayHint | OK | | |
| textDocument/codeLens | OK | | |
| textDocument/codeAction | OK | | |
| textDocument/formatting | OK | | |
| textDocument/references | OK | | |
| textDocument/prepareRename + rename | OK | | edit 2 处，未应用落盘 |
| textDocument/diagnostic（pull） | OK | OK(B) | 各 8 条 unused-import |
| workspace/symbol | OK | OK(B) | 跨项目可见（设计行为） |
| workspace/diagnostic（pull） | OK | | |
| callHierarchy/prepare | OK | | |
| typeHierarchy/prepare | OK | | |
| $/cancelRequest | OK | | 返回 -32800 canceled |

### 二、并发与编辑

| 场景 | 结果 |
|---|---|
| 独立连接并发 ×5 | 5/5 OK |
| 同连接加锁并发 ×8 | 8/8 OK |
| 双客户端 didOpen 同一文件 | A/B 诊断各自正常 |
| A 编辑（didChange）后 B hover | OK |
| didChangeWatchedFiles（touch）后 hover | OK |

### 三、生命周期与异常

| 场景 | 结果 |
|---|---|
| 主连接断开后 daemon 存活、其他客户端继续 | OK |
| 全部断开后 daemon 退出 | OK |
| didChangeWorkspaceFolders 动态加根 | OK：initialize 0.00s、Importing 8.9s、新根 documentSymbol 可用；⚠️ 未触发 workspace/diagnostic/refresh |
| socket 残留（SIGKILL 后重启） | OK：自动删残留重建 |
| proxy 失去 daemon（SIGKILL daemon） | 修复后 OK：proxy 退出码 0（修复前卡死） |
| 两进程同时启动竞态 | OK：一个 daemon + 一个 proxy，initialize 正常 |
| 原模式 stdio 单实例 | OK：initialize + hover |
| 单元测试 `cargo test` | 159 passed / 0 failed / 1 ignored |

### 四、真实集成（OpenIDEA）

| 项 | 结果 |
|---|---|
| 重启后自动拉起 | 5 进程（1 daemon + 4 proxy），全部 --shared |
| 跳转/补全/诊断 | 正常 |
| 内存 | daemon ~1.2GB + 4 proxy ×2MB（原 ~3.5GB） |

## 发现并修复的问题

1. **proxy 在 daemon 关闭后不退出**（本次测试发现）：`run_proxy` 的 down 线程 EOF 后只 `break`，主线程卡在 `up.join()`（stdin 阻塞）。修复：down 线程 EOF 直接 `process::exit(0)`。
2. （先前已修）`Task::Response` 未携带 client id，响应发错客户端；`Task::Diagnostics` 只通知 client 0；进度通知只广播 client 0。

## 未覆盖 / 限制

- 长稳定性（daemon 数天运行）未验证。
- rename 返回的 WorkspaceEdit 未实际落盘。
- didChangeWorkspaceFolders 后未发送 `workspace/diagnostic/refresh`（pull 客户端可能依赖该刷新才重拉诊断，待观察）。
- daemon 与 proxy 同时 SIGKILL 的极端组合、多个 daemon 并存的竞态未覆盖。
- 压测是短时（分钟级），非长时间高并发。
