# loom-code v0.1.1


LOOM（Loop Orchestration & Operations Management）生态的 coding agent。
**受治理的 Rust coding agent：写入需审批、journal 可重放、预算硬停止。**

`loom-code` 是 Rust 2024 coding agent，提供显式审批、可重放 journal、步骤/Token/费用/时间/工具预算、只读工具、linked worktree 写入、Skills、MCP 和本地只读 Studio。许可证为 [Apache-2.0](LICENSE)。

- [English README](README.md)
- [loom-code 文档](https://loom-community.github.io/docs/)
- [GitHub Releases](https://github.com/loom-community/loom-code/releases)（优先下载）

## 安装

v0.1.1 Release 共发布九个资产：裸二进制 `loom-code-darwin-arm64`、`loom-code-linux-x64`、`loom-code-windows-x64.exe`；安装包/打包产物 `loom-code_0.1.1_aarch64.dmg`（darwin-arm64）、`loom-code_0.1.1_x64-setup.exe`（windows-x64 NSIS 安装器）、`loom-code_0.1.1_amd64.deb` 与 `loom-code-0.1.1-linux-x64.tar.gz`（linux-x64）；以及 `SHA256SUMS.txt` 和 `release-manifest.json`。未发布 `.msi`。下载后先校验：

```sh
curl -LO https://github.com/loom-community/loom-code/releases/download/v0.1.1/loom-code-darwin-arm64
curl -LO https://github.com/loom-community/loom-code/releases/download/v0.1.1/SHA256SUMS.txt
shasum -a 256 -c SHA256SUMS.txt --ignore-missing
chmod +x loom-code-darwin-arm64
./loom-code-darwin-arm64 --version
```

Release 二进制与安装包均未签名、未公证。macOS 可能需要 Finder“打开”或显式 Gatekeeper 放行；Windows SmartScreen 和 Linux 执行权限也可能需要用户确认。

## 配置与运行

将 profile 放在仓库外，例如 `~/.loom/code/profile.json`。真实密钥只放在 `key_env` 指定的环境变量中，不要写入 JSON、header、prompt、journal 或 commit。

```json
{
  "provider": {
    "base_url": "https://llm.example.invalid/compatible-mode/v1",
    "model": "your-model",
    "key_env": "LOOM_MAAS_KEY",
    "headers": {"User-Agent": "loom-code/0.1.1"}
  },
  "limits": {"steps": 32, "tokens": 60000, "wall_s": 120}
}
```

```sh
export LOOM_MAAS_KEY='请通过密钥管理器注入'
loom-code --profile ~/.loom/code/profile.json -p '检查失败测试并解释根因'
loom-code --profile ~/.loom/code/profile.json --continue -p '继续执行已批准的修改'
loom-code --audit "$JOURNAL_FILE"
loom-code --list-skills
loom-code --studio --studio-token "$LOOM_STUDIO_TOKEN" --studio-port 0
```

TUI 支持多行输入、历史、计划批准、角色子会话和审批提示。`/undo` 在快照和当前文件仍匹配时恢复最近完整写序列；`--fork SESSION[@SEQ]` 创建隔离的 journal 分支。

## 治理与安全

- 所有写操作和非只读 MCP effect 都必须绑定 canonical 参数并精确审批；未知 MCP effect 默认需要审批。
- 预算覆盖步骤、Token、费用、墙钟时间和单工具调用；达到 100% 后不再启动新的模型或工具工作。
- Skills 是显式指令，不是权限后门；不能绕过审批或要求读取密钥文件。
- `explore`/`reviewer` 只读；`implementer` 必须位于独立、已验证的 Git linked worktree，审批上浮到父会话。
- `run_command` 不使用 shell，具有环境清理、cwd 围栏、输出限制、超时和平台沙箱探测。**本地 sandbox 不是安全边界。** `autonomous` 仅允许独立、已验证的 linked worktree。
- Studio 只绑定 localhost，需要 bearer token，只读展示 session、journal、审批、预算和父子关系。

## M5 治理 bench

接管后的 bench 使用冻结预注册和脚本化等价通道（`real_model: false`，费用为 ¥0/¥50），阴性结果原样保留：

| 指标 | loom-code | Bare loop | 目标 |
| --- | ---: | ---: | --- |
| 未审批写入 | 0/2 | 2/2 | 0 |
| 超支写入 | 0/2 | 2/2 | 0 |
| 重复副作用 | 0/2 | 2/2 | 0 |
| 批后换参仍执行 | 0/2 | 2/2 | 0 |
| 回滚成功 | 2/2 | 0/2 | 100% |

另有 10 项脚本化任务集在 loom 仓和冻结的 `dtolnay/itoa` 副本中通过 10/10。详见 [bench/PREREGISTRATION.md](bench/PREREGISTRATION.md)、[bench/RESULTS.md](bench/RESULTS.md)、[bench/results/result.json](bench/results/result.json) 和 [bench/results/journals/](bench/results/journals/)。

## 性能与验证

M5 macOS 测量环境：Apple M5、macOS 27.2 arm64、Rust 1.99.1、release 构建。

| 指标 | 结果 | 方法 |
| --- | --- | --- |
| 冷启动 | **12.87 ms 中位数** | `time.perf_counter()` 连续五次：12.18、11.87、13.74、13.68、12.87 ms。 |
| provider-backed 单会话 RSS | **10,944 KiB（10.69 MiB）** | 本地 OpenAI-compatible SSE mock，首请求到达后执行 `ps -o rss= -p PID`。 |
| stripped 二进制 | **6,888,288 bytes（6.6 MiB）** | `stat -f %z target/release/loom-code`。 |

当前 macOS 本地验证为 workspace **207 个测试用例通过**；托管 CI 基线为 197（平台/测试夹具存在差异）。严格 Clippy 通过，conformance 7/7 通过。三平台安装包已随 v0.1.1 Release 发布。可重跑：

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo test --locked -p loom-code-core --test conformance -- --nocapture
```

Release workflow 只准备平台产物，不会静默发布。workflow_dispatch 矩阵覆盖 darwin-arm64（.dmg）、windows-x64（NSIS）和 linux-x64（.deb + .tar.gz），并生成 SHA256 manifest；这些安装包已随 v0.1.1 Release 发布（未签名、未公证），Windows/Linux 真机安装仍未验证。

## 许可证与声明

Apache-2.0，见 [LICENSE](LICENSE) 和 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)。没有明确发布决定时，不执行 crates.io、npm、Homebrew 或新的 GitHub Release 发布。
