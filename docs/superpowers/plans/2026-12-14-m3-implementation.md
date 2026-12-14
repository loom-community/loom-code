# loom-code M3 实现计划

> **面向 AI 代理的工作者：** 必需子技能：使用 subagent-driven-development 或 executing-plans 逐任务实现此计划。

**目标：** 实现 M3 计划、三类子代理、checkpoint replay、fork、Linux 沙箱状态与对抗证据。

**架构：** 新模块保持纯数据和 journal 边界，`AgentLoop` 负责协调审批上浮、预算 reserve/settle 和计划偏离。CLI 只解析 `--fork`、计划批准和角色入口，TUI 继续消费 `Event`。

**技术栈：** Rust 2024、serde_json、git2、现有 Journal/Budget/Session/Tokio。

---

### 任务 1：计划模式
**文件：** 创建 `crates/core/src/plan.rs`，修改 `crates/core/src/loop_state.rs`、`crates/core/src/lib.rs`，测试 `crates/core/tests/m3_plan.rs`。
- [ ] 写结构化计划生成、批准后切换 default、偏离路径重新审批的失败测试。
- [ ] 运行测试确认失败。
- [ ] 实现 Plan/PlanStep、plan_id、批准和 path allowlist 校验。
- [ ] 运行 core 与 CLI 计划测试。

### 任务 2：子代理与预算
**文件：** 创建 `crates/core/src/subagent.rs`，修改 budget/session/loop_state/lib，测试 `crates/core/tests/m3_subagent.rs`。
- [ ] 写角色工具收窄、linked worktree、父子 journal、预算划拨、审批上浮失败测试。
- [ ] 运行测试确认失败。
- [ ] 实现 role policy、ChildBudget、worktree 创建/验证、父会话 approval channel。
- [ ] 运行测试并检查越权、超支、子自批均被拒。

### 任务 3：Checkpoint 与 replay
**文件：** 创建 `crates/core/src/checkpoint.rs`，修改 journal/loop_state/lib，测试 `crates/core/tests/m3_checkpoint.rs`。
- [ ] 写阈值 checkpoint、摘要状态、审批 hash 失效、journal replay 测试。
- [ ] 运行测试确认失败。
- [ ] 实现 checkpoint 事件、恢复 reducer 和绑定复验。
- [ ] 运行 checkpoint 测试及 journal audit。

### 任务 4：Fork
**文件：** 创建 `crates/core/src/fork.rs`，修改 session/CLI/TUI，测试 `crates/cli/tests/m3_fork.rs`。
- [ ] 写 fork 分叉点、父子隔离、standing grant 不继承测试。
- [ ] 运行测试确认失败。
- [ ] 实现 fork metadata、journal fork event、`--fork` CLI 入口。
- [ ] 运行 CLI fork 测试。

### 任务 5：Linux 沙箱状态与文档
**文件：** 修改 `crates/core/src/write_tools/command.rs`、README.md、THIRD_PARTY_NOTICES.md。
- [ ] 写 Landlock/bwrap/降级状态可测测试。
- [ ] 实现平台探测和明确降级字符串，不伪称隔离。
- [ ] 对齐 README 的 undo、沙箱和 M3 运行方式。

### 任务 6：集成 E2E、指标、验收
**文件：** 创建 `target/m3bridge.py`（不提交），修改 README 和对抗测试。
- [ ] 运行 workspace test、clippy、conformance。
- [ ] 运行无 key 的等价 explore/implementer/reviewer loopback E2E。
- [ ] 复测 macOS 启动、RSS、二进制大小，扫描密钥和绝对路径。
- [ ] 提交、推送 origin/main，确认 CI。
