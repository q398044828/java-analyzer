# 多窗口共享 java-analyzer（单 daemon 模式）

## 目标
OpenIDEA 每个窗口各起一个 java-analyzer（8 个项目 → 8 个进程 ≈ 8GB）。
本改动让第一个进程当 daemon、其余透明转发，8 个项目共享一个分析进程。

## 方案
- `--shared` 模式：进程启动时尝试连接 `/tmp/java-analyzer-daemon.sock`
  - 连不上 → 当 daemon：bind socket，stdio 服务第 0 个窗口，socket 服务其余窗口
  - 连得上 → 当 proxy：stdin/stdout 与 socket 之间双向透传，不建 AnalysisHost
- 复用已有能力：多根工作区（`workspace_roots`、`DidChangeWorkspaceFolders`）、Salsa 单 Workspace、跨根符号/类路径共享；仅新增连接层与 per-client 路由
- IDE 接入零改动（仍是 stdio、仍是每个窗口一个子进程）

## 部署（macOS）
OpenIDEA 的 Update 会重置 `tools/java-analyzer` 目录，被覆盖后按下面恢复：
1. 构建：`cargo build --release --bin java-analyzer`
2. 备份：`cp bin/java-analyzer-real bin/java-analyzer-real.bak`
3. 替换：`cp target/release/java-analyzer bin/java-analyzer-real`
4. 壳脚本 `bin/java-analyzer`（自动注入 `--shared`）：
   ```sh
   #!/bin/sh
   DIR=$(cd "$(dirname "$0")" && pwd)
   case "${1:-}" in
     --version|--help|-h|--shared) exec "$DIR/java-analyzer-real" "$@" ;;
     *) exec "$DIR/java-analyzer-real" --shared "$@" ;;
   esac
   ```
5. 重启 analyzer：kill 掉 `java-analyzer-real` 进程，OpenIDEA 会自动重启（带 `--shared`）

## 验证（2026-12-11 18:46–18:49 实测）
- 单元测试：`cargo test` 159 passed / 0 failed
- 共享协议测试：A(stdio)+B(socket) 双客户端，initialize / 进度广播 / 关闭后存活 全部通过
- OpenIDEA 集成：
  - 5 窗口 → 1 daemon(持 socket) + 4 proxy，进程命令行全部为 `java-analyzer-real --shared`
  - 真实项目 definition 返回 Location（voucher-engine，`Definition` 带 targetRange）
  - kill 全部 analyzer → OpenIDEA 自动重启全部进程
  - 重启 OpenIDEA → 5 个窗口全部自动拉起 daemon/proxy，socket 重建

## 已知限制
- OpenIDEA Update 会重置 tools 目录（需重新部署）
- OpenIDEA 配置页的 Arguments 不写入 settings.toml（`args`/`arguments` 键均未被识别），只能用壳脚本注入；UI 里显示的参数即实际参数
- 每个窗口的 `shutdown`/`exit` 只作用于该窗口：第 0 个窗口关闭后 daemon 继续服务其余窗口，其他窗口的请求不受影响
- 所有窗口关闭后 daemon 退出并自删 socket

## 回滚
`cp bin/java-analyzer-real.bak bin/java-analyzer-real`，并恢复原始 `bin/java-analyzer` 二进制

## 共享模式全功能回归（2026-12-12 实测）

双客户端（A=主连接 stdio、B=socket 共享连接）逐项验证所有 LSP 能力：

| 功能 | 结果 |
|---|---|
| initialize（A 主 / B 共享） | ✅ |
| initialized 通知 | ✅ |
| definition / declaration | ✅（import 未加载类返回空数组属正常） |
| hover / completion / signatureHelp | ✅ |
| documentSymbol / workspace/symbol | ✅ |
| references | ✅ |
| prepareRename / rename | ✅ |
| codeAction / formatting | ✅ |
| semanticTokens/full | ✅ |
| inlayHint / codeLens | ✅ |
| diagnostic（pull 模式） | ✅（A/B 各收到 8 条 unused-import） |
| A 断开后 B 继续工作 | ✅ |
| 诊断推送（push 模式） | OpenIDEA 用 pull，不触发；`notify_all` 已修备用 |

**进程与内存**（5 窗口）：
- daemon：1236MB（唯一持索引者）
- 4 个 proxy：各约 2MB
- 合计约 1.25GB（原模式 5 进程各 500–900MB，约 3.5GB）

