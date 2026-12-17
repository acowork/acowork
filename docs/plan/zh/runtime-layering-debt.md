# Runtime 分层重构 — 债务与坏味道清单（ADR-133）

**用途**：路径搬迁 / 包 service 薄封装时**只记录、不顺手改业务**。后续单独开优化项消化。  
**原则**：本文件不是设计稿；条目写清「现状 / 为何别扭 / 建议方向」即可。  
**状态**：S0–S4 路径债已收口；下方「仍开放」仅剩业务坏味道（D-008 / D-009）。

---

## 记录约定

- 发现时机：S1 路径改名、S2 薄封装、S3 物理迁 domain 时随手追加
- 不在重构 PR 里修这里的业务问题（除非阻断编译或红线）
- 条目 ID：`D-NNN`，只增不改号

---

## 仍开放（业务坏味道，非路径债）

### D-008 — Avatar PUT 拆两条写路径

- **现状**：`AvatarConfigService::update` 内部仍先写 avatar 字段（`update_agent_config`），再 `apply_name`。顺序与原来的 handler 一致
- **为何别扭**：同一资源两套写入，易漏一致性
- **建议方向**：以后再谈是否合并 writer

### D-009 — MCP PUT 成功后 clear 在 persist 之前

- **现状**：`AgentToolsService::apply_mcp_server_selection` 先清消失的名字再 persist；失败也会清状态
- **为何别扭**：失败不回滚 clear
- **建议方向**：另开行为变更 PR

---

## 已消化

### D-001 — SessionControlService 落地（create/open/visibility/close/delete + slot）

### D-002 — `service` 不再 re-export 具体 `Runtime*` / `*_impl`

### D-003 — adapter 旧路径 `http`/`mqtt`/`usecases` 收口

### D-004 — MQTT catalog 持久化经 AgentTools / provider service

### D-005 — SessionAction（入队）与 InboundDispatch（消费）分轨

### D-006 — ChatUsage HttpState late-bind slot

### D-007 — `resolve_skill_mode` 落在 skill_catalog_impl

### D-010 — panel 面薄封装完成（announce 故意留 adapter）

### D-011 — SessionControl HTTP 经 slot；MQTT announce 留 adapter

### D-012 — SessionControl 误挂方法删除；workspace 接线；config/action 分轨

### D-014 — 业务模块物理迁入 `middleware/domain`；红线收紧

### D-015 — `middleware/common/util` 模块注释英文化

### D-017 — 根路径过渡 `pub use` 删除

### D-018 — WorkingStats/ShellRisk/Rag HTTP slots + MQTT tools/config cache

### D-016 — Standalone CLI 经 `StandaloneChatService`；`AgentLoop` 留在 domain（stdin 语义独立，不并 SessionControl）

### D-019 — `config` / `error` 迁入 `model`；`SummaryError` 下沉；`from_cli` 留在 adapter；红线去掉 `config|error` allow；根 `pub use` 别名已删
