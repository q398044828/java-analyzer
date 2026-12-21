# 多窗口共享 java-analyzer（独立 daemon 模式）

## 目标
OpenIDEA 每个窗口各起一个 java-analyzer（8 个项目 → 8 个进程 ≈ 8GB）。
`--shared` 让所有窗口共用同一个**独立**分析 daemon：窗口进程只做 stdio↔socket 的
proxy，不再由某个窗口兼任 daemon，窗口关闭/被杀不会带走 daemon 或其他窗口的服务。

## 进程模型
- 每个窗口的 `java-analyzer --shared` 先尝试连 `/tmp/java-analyzer-daemon.sock`；
  连上就 `run_proxy`（stdin/stdout 字节透传，不建 `AnalysisHost`）。
- 连不上时，该窗口以 `setsid`（并通过中间 fork 让 daemon 被 init/launchd 收养）拉起
  `java-analyzer --daemon`；daemon 的 stdin/stdout/stderr 全部指向 `/dev/null`，不继承
  窗口 stdio。随后该窗口退化为普通 proxy。
- daemon 只监听 Unix socket，等窗口接入；**所有窗口（包括第一个）都通过 socket 提供
  LSP 连接**，不再有由 stdio 服务的“第 0 号主客户端”。因此编辑器关闭某个窗口时按进程组
  发信号/`SIGKILL` 只会影响该窗口的 proxy。
- 并发冷启动用 `/tmp/java-analyzer-daemon.sock.lock` 上的非阻塞 `flock` 选主：
  抢不到锁的进程探测已有 socket，确认可连后直接退出，不会阻塞等锁；拿到锁的 daemon
  绑定 socket，残留 socket 会在确认锁后清掉。
- 最后一个客户端断开后 daemon **不立即退出**：保留已导入工程，等
  `JAVA_ANALYZER_IDLE_TIMEOUT_MS`（默认 30000ms）空闲超时再退出并删除 socket；
  期间新窗口可复用已加载工程，若新窗口声明了不同根则按根卸载旧工程、导入新根。
  有窗口在线时不会触发空闲退出。
- socket 路径可用 `JAVA_ANALYZER_SOCKET` 覆盖（测试/多实例使用）。

## 每个窗口独立的初始化选项与语言
- daemon 为每个客户端单独保存 `initialize` 带来的 `capabilities`、
  `initializationOptions`（解析成 `Config`）和 `locale`：
  - `initialize` 响应里的 `serverCapabilities` 按该客户端被调用/回复时的配置生成；
  - completion / codeLens / 新文件模板 / applyEdit / snippet 等按该客户端配置；
  - 进度通知（`workDoneProgress`）、动态注册监听器、pull diagnostics、
    `diagnostics.refresh` 等能力过滤按目标客户端自己的配置；
  - 语言按客户端线程局部保存（`base_db::LANG` 改为 thread-local），诊断缓存键包含
    语言，避免中英文/不同 locale 窗口互相污染。
- daemon 仍为后台工程导入/共享索引保留一份“引擎配置”：取第一个完成 `initialize`
  的客户端；该客户端修改配置会更新引擎配置并在需要时重载工程。引擎窗口断开后，
  自动把引擎交给仍在线的、已完成 `initialize` 的最小 `ClientId`；若它的工程模型相关
  选项（JDK/编码/Maven/Gradle 等）不同则触发重新导入。尚未 `initialize` 的新连接不会
  被选中（避免它接管后仍沿用旧引擎选项）。
- 每个窗口的 `didChangeConfiguration` 只改自己的配置；只有当前引擎窗口的修改才会影响
  共享工程加载。

## 已知限制
- 仅 Unix/macOS（依赖 Unix socket、`flock`、`setsid`/`fork`）；Windows 传输尚未实现。
- 工程模型（`ProjectGraph`）只维护一个 JDK/类路径合并结果：不同窗口 `jdkHome`
  不同时无法同时按各自 JDK 索引同一份多根工程，实际以引擎窗口配置为准；其它能按客户端
  生效的选项按各自窗口生效。首次用不同 `jdkHome` 的窗口若成为新引擎，会触发工程重载。
- 空闲保留期默认 30s 内 daemon 仍占用已加载工程内存；期间无窗口也保留（可用
  `JAVA_ANALYZER_IDLE_TIMEOUT_MS` 调小；`0` 或非法值回落默认 30s）。
- OpenIDEA Update 会重置 `tools/java-analyzer`，被覆盖后需重新部署。
- OpenIDEA 配置页的 Arguments 不写入 settings.toml，只能由壳脚本注入 `--shared`。

## 部署（macOS）
1. 构建：`cargo build --release --bin java-analyzer`
2. 备份：`cp bin/java-analyzer-real bin/java-analyzer-real.bak`
3. 替换：`cp target/release/java-analyzer bin/java-analyzer-real`
4. 壳脚本 `bin/java-analyzer` 自动注入 `--shared`：
   ```sh
   #!/bin/sh
   DIR=$(cd "$(dirname "$0")" && pwd)
   case "${1:-}" in
     --version|--help|-h|--shared) exec "$DIR/java-analyzer-real" "$@" ;;
     *) exec "$DIR/java-analyzer-real" --shared "$@" ;;
   esac
   ```
5. 杀掉旧的 `java-analyzer-real` 进程，OpenIDEA 会按 `--shared` 自动重启各窗口。

## 验证
本次改造的测试代码保留在本地，不随仓库提交；以下为本地验证覆盖的场景与结果：
- 单元/协议级验证：
  - 每个窗口独立 `initializationOptions`（codeLens 命令不同）、独立 capabilities
    （snippet 能力不同）、独立 locale（诊断消息语言互不污染）；
  - 引擎窗口断开后新引擎按自己的编码重载；新引擎改配置触发重载；`didChangeWorkspaceFolders`
    按根卸载/共享根保留、最后一个窗口关闭卸载其文件；
  - 非引擎窗口改配置不污染引擎配置（stdio+shared 与独立 daemon 模式）；
  - 引擎窗口退出后由已初始化的在线窗口接管引擎，新引擎配置与原引擎不同时重新导入；
  - 非引擎客户端断开移除其根后的重载使用引擎配置，不误用离开客户端的配置；
  - 未初始化窗口不阻塞引擎交接；
  - daemon 最后一个窗口断开后等待空闲超时才退出、空闲期内重连复用/切换根；
  - 原有单客户端 stdio 模式、stdio+共享混合模式回归；
  - thread-local 语言与按语言分键的诊断缓存回归。
- 真实进程验证（Unix only）：
  1. 第一个 `--shared` 窗口拉起独立 `--daemon`：daemon ppid 不是窗口 proxy、pgid/会话独立；
  2. 第二窗口复用同一 daemon；窗口 shutdown/exit 后 proxy 退出而 daemon 和第一窗口继续工作；
  3. 对第一个窗口进程组发 `SIGKILL` 后 daemon 仍存活，新窗口可重新接入并正常查询；
  4. 最后客户端断开后 daemon 不立即退出（保留期内），空闲超时后退出并删除 socket；
  5. daemon 被 `SIGKILL` 留下残留 socket 时，新窗口能清理残留并拉起新 daemon；
  6. 两窗口并发冷启动最终只有一个 daemon，两者都可服务，关闭一个后另一个继续，最后空闲退出。
- 说明：手动/自动验证均检查无残留 `target/debug/java-analyzer --daemon` 进程。

### 历史实测（2026-12-11 共享 daemon 基础功能）
- 5 窗口 → 1 daemon + 4 proxy，内存约 1.25GB（原模式 5 进程约 3.5GB）；
- 双客户端 A(stdio)+B(socket) 的 initialize / definition / hover / completion /
  documentSymbol / references / rename / codeAction / formatting / semanticTokens /
  diagnostics 等功能逐项通过；该轮为旧“第一窗口兼任 daemon”模型，现已改为独立 daemon。

## 回滚
`cp bin/java-analyzer-real.bak bin/java-analyzer-real`，并恢复原始 `bin/java-analyzer` 二进制；
同时删除残留 `/tmp/java-analyzer-daemon.sock` 与 `.lock`（如无运行中的 daemon）。
