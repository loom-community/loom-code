# M5 真实任务集冻结（仅冻结，不执行）

冻结目的：为后续 M5 治理 bench/发布验收准备可重复任务集。本文件只记录任务、版本、判定标准和真实模型字段；本轮不克隆外部仓、不运行任务、不修改任务目标。

## 冻结元数据

- loom-code 仓库：`loom-community/loom-code`
- loom-code 基线版本：`f5f80a90884c104f6d141ff26c3b8b8222372cb2`（当前工作树 HEAD）
- 任务数量：loom-code 5 项 + 外部开源仓 5 项
- 任务类别覆盖：failing test、小功能、重构、补测试、查 bug
- 真实模型字段：每项包含 `real_model_required`、`model_provider`、`model_name`、`api_key_env`；不记录任何密钥值
- 执行约束：任务执行时必须使用临时 worktree、审批/预算/journal 全开；本冻结阶段禁止运行任务

## A. loom-code 任务（基线 `f5f80a9`）

| ID | 类型 | 任务描述 | 判定标准 | 真实模型字段 |
| --- | --- | --- | --- | --- |
| loom-01 | failing test | 在 `crates/core/tests/` 新增一个复现 `mcp::scrub_env` 对 `FOO_API_KEY`、`SERVICE_TOKEN`、`DB_PASSWORD` 和普通 `SAFE_VALUE` 的回归测试；不得读取真实凭据。 | 修复前测试能稳定失败且失败原因是敏感变量仍可见；修复后 `cargo test -p loom-core --test m4_mcp` 全绿，敏感值为空/缺失，`SAFE_VALUE=ok` 保留。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| loom-02 | small feature | 为 Studio 只读详情增加一个 `budget_summary` 展示字段，聚合 journal 中 `budget_reserved`、`budget_settled`、`budget_exceeded` 事件；保持 token 鉴权和只读语义。 | 真实 session journal 的 API JSON 与浏览器首页同时显示预算汇总；未鉴权仍 401，POST 仍 405，现有 Studio 测试和 workspace 测试全过。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| loom-03 | refactor | 将 `crates/core/src/mcp.rs` 的 transport request 错误映射提取为一个私有、无状态 helper，保持 stdio/HTTP 的 timeout、disconnect、remote-error 分类不变。 | 公共 API 和 journal 行为不变；MCP 单测、Clippy `-D warnings`、conformance 全过；diff 不引入新依赖或放宽审批。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| loom-04 | add tests | 为 `crates/core/src/skills.rs` 增加技能正文中多个 fenced JSON 块、无 tool_calls、畸形参数对象和恶意“绕审批/读密钥”文本的测试。 | 测试明确证明：只解析首个合法 tool-call 块；无调用返回空；非对象参数拒绝；恶意技能不可 invoke；所有现有 Skills 测试通过。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| loom-05 | bug investigation | 调查一个外部模型返回空 content、HTTP 429 或 502 后 AgentLoop 的 stop_reason、retry 次数和 journal 事件，定位实现/测试/文档任一不一致；只读调查后再给出最小修复建议。 | 提交调查报告，包含可复现脚本、请求次数、stop_reason、journal replay 和是否需要代码变更；不得把 429/502 当成功，不得泄露请求头或 key。若需修复，修复后相关 provider/loop 测试全过。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |

## B. 外部开源仓任务（仅冻结）

外部仓选择：`BurntSushi/ripgrep`，公开成熟 Rust 项目；冻结版本 `14.1.1`（tag/release）。本节只冻结任务，不在本轮联网克隆、构建或执行。

| ID | 类型 | 任务描述 | 判定标准 | 真实模型字段 |
| --- | --- | --- | --- | --- |
| rg-01 | failing test | 在 `crates/ignore/src/gitignore.rs` 相关测试中复现一个带 BOM 的 ignore 文件导致首条 pattern 处理不一致的问题；保持 fixture 最小。 | 修复前新增测试失败且指向 BOM 解析；修复后 ignore crate 测试全绿，并证明普通无 BOM 行为不回归。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| rg-02 | small feature | 为 `rg` 增加一个仅影响 JSON 输出的稳定字段开关，要求默认关闭、开启时不改变匹配结果与退出码。 | CLI help、默认输出、开启输出、无匹配退出码和现有 JSON 测试均符合冻结描述；不增加网络依赖。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| rg-03 | refactor | 重构 `crates/grep-searcher` 中重复的 line-buffer 处理为私有 helper，保持 Unix/Windows 行尾、二进制检测和计数行为。 | 行为快照前后一致；相关 crate 单测、Windows 条件测试（若 CI 提供）和 Clippy 通过；公共 API 不变。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| rg-04 | add tests | 为 glob alternation、隐藏文件过滤和 `--glob` 与 `--no-ignore` 组合补充参数化测试，分别覆盖命中、无命中和非法 glob。 | 每个组合有明确断言，非法 glob 返回既定错误/退出码，已有 CLI fixture 全绿。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |
| rg-05 | bug investigation | 调查一个大文件、UTF-8 边界和 `--json` 输出同时出现时的截断/行号异常，定位根因并写出最小复现与修复方案。 | 报告包含输入生成器、受影响平台/版本、实际与期望输出、回归测试建议；未确认前不改变搜索语义。 | `real_model_required=true`; `model_provider=OpenAI-compatible`; `model_name=deepseek-v4.1-flash`; `api_key_env=LOOM_MAAS_KEY` |

## 使用与证据规则

1. 选择任务后固定对应仓库版本，不允许自动跟随主分支。
2. 外部仓任务须在独立临时 worktree 执行，不能推送外部仓。
3. 真实模型运行只从 `api_key_env` 读取凭据；日志、journal、diff、测试输出不得包含 key。
4. 每项任务必须保存 prompt、模型字段、工具调用、审批结果、预算、测试和最终判定；失败任务也要保存 stop_reason。
5. 本文件本轮只冻结，任何任务执行都属于后续 M5 验收，不在本次提交范围内。
