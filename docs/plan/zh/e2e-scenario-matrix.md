# E2E 场景矩阵

取代已删除的 `docs/plan/zh/e2e-frontend-smoke-test.md`：那份文档列的是一份逐条的
测试步骤清单，它维护的"用例编号"和代码里的测试函数名很快就不再对应。这份矩阵换一个
角度——**每一行是一个真实发生过的缺陷**（现象 → 根因层 → 当时怎么发现的 → 现在由谁
守着），而不是一个设想的测试步骤。

## 验收口径

不报覆盖率百分比，和 `dev/ci.sh` 里 `run_cov` 那段注释同源：全仓数字只会诱导写没有
断言的测试去凑行数。

口径只有一条：

> **所有「可自动化 = 强」的行都必须有 `test_id`，且对应用例在 CI 里失败即构建失败。**

换句话说，这一列是待办清单，不是成绩单。标了「强」却空着 `test_id` 的行，就是还没人
守着的回归。

## 列说明

- **可自动化** — 强 / 中 / 弱。强 = 有确定性的判据且便宜，应当进 CI；中 = 能测但要
  真机或渲染环境；弱 = 自动化成本高于收益，保持手工（理由写在「去处」列）。
- **去处** — smoke（`dev/e2e_frontend_smoke/smoke_test.py`）、wire mock
  （`dev/e2e/mock_openai.py` 驱动的确定性 LLM 桩）、L3（需要真实桌面/真机）、
  组件测试（vitest）、eval（离线指标，不进 E2E）。
- **test_id** — 落测试时由实现者填写；空 = 待补。
- **状态** — `已有` / `挂 CI` / `待补`，由主持维护。

## A. 跨进程状态传播

| # | 现象 | 根因层 | 当时如何发现 | 可自动化 | 去处 | test_id | 状态 |
|---|---|---|---|---|---|---|---|
| 1 | PM 派任务后 agent 界面 session tab 不刷新（切个 agent 才出来） | Runtime：`sessions/created` 只由 HTTP `POST /sessions` 发，PM dispatch 路径漏发 | 用户手测 | 强 | smoke | | 待补 |
| 2 | 执行 session 中途 idle 后群聊侧停在中断状态、`ask_question` 卡不再转发（但从群聊发消息又能同步） | Runtime/Gateway：执行状态同步只挂在群聊发起入口 | 用户手测 | 强 | smoke | | 待补 |
| 3 | Desktop 重启后运行中的执行 session 不自动恢复；手动打开只有 50 条、翻不动，切别的 session 再切回来才对 | Desktop 启动无恢复 + 前端填充逻辑 | 用户手测 | 强 | smoke / L3 | | 待补 |
| 4 | `ask_question` 卡片没写进群聊日志 | Gateway/会话写入 | 人工测试 | 强 | smoke | | 待补 |
| 5 | 群聊 panel 路由 404（真因：在跑的 `acowork-user` 二进制来自另一个 commit） | 部署 / 二进制新鲜度 | 人工测试 | 强 | build stamp 守卫（boot 后逐进程核对 `git rev-parse HEAD`） | `test_tc_boot_01_build_stamps`（`dev/e2e_frontend_smoke/smoke_test.py`） | 已有 |

> 第 5 行的判据：Gateway 用 `sibling_binary` 把 sidecar 定位到"gateway 文件旁边"，
> 所以 `cargo build -p acowork-gateway` 只换 Gateway、`acowork-user` 原地不动，就得到
> 一棵半新半旧的进程树。产品侧只**上报** build stamp（`HealthResponse.build_stamp`、
> gateway `/health`、`/api/services/diagnose` 的 `gateway.build_stamp`），不校验——
> 混版本是合法部署态（in-app updater 逐文件替换 core bundle、BYO relay 两端各自升级），
> 校验只在 harness 里做。`--allow-stale` 是逃生门。

## B. 身份与权限

| # | 现象 | 根因层 | 当时如何发现 | 可自动化 | 去处 | test_id | 状态 |
|---|---|---|---|---|---|---|---|
| 6 | 切账号后群聊 admin 头像显示成 nicholas；执行 session 里用户头像/名字变成当前登录用户 | Runtime 单用户 `user_profile` 单值 + 前端执行面读当前用户 | 用户手测 | 中 | L3 | `case2-exec-initiator.spec.ts`（`apps/acowork-desktop/e2e`） | 已有 |
| 7 | 群聊点「查看执行」一直 loading 进不去 | Desktop：只读 session tab 被 `is_active` 剪掉 + `resolveActiveSession` 抢 | 用户手测 | 弱 | L3（见文末 L3 清单） | `case1-view-run.spec.ts`（`apps/acowork-desktop/e2e`） | 已有 |
| 8 | 项目 owner 写不了自己群聊的 `chat.md`（只有平台 admin 能） | user-service：ProjectGroup session 的 owner 恒 `None` | 用户手测 | 强 | smoke | （ADR-135 已退役群聊 `chat.md`，该写入路径本身已不存在——用例应在写权限的新入口上重立） | 待补 |
| 9 | 普通成员能看到 group `chat.md` 卡片 | 前端权限门禁 | 用户手测 | 强 | 组件测试 | `UserGroupMembersPanel.test.tsx` → `mounts the ADR-138 panel card (and not the retired chat.md card)` | 已有 |
| 10 | 非发起方能写别人的执行 session（pin 路径绕过），admin 也能写 | Runtime：`deliver_pinned_turn` 缺 initiator 校验 | 代码 review | 强 | 已有用例 | 该路径已在 ADR-100 重构中取消，当前同义守卫是 `session_intervention_e2e.rs::a_stranger_cannot_press_the_controls_either` 与 `session_visibility_e2e.rs::card_answers_gate_on_membership_not_write` —— 需确认二者覆盖了原行描述的全部写入面 | 待补 |
| 11 | PM 的 update/delete/add_member 任何登录用户都能调 | pm handler 没 owner 判定 | 代码 review | 强 | smoke | | 待补 |
| 12 | `created_by` 与最后编辑人混淆 | 语义（非 bug） | 用户手测 | 中 | 协议断言（PATCH 后 `created_by` 不变） | | 待补 |

## C. 上下文 / 提示词 / 压缩

| # | 现象 | 根因层 | 当时如何发现 | 可自动化 | 去处 | test_id | 状态 |
|---|---|---|---|---|---|---|---|
| 13 | chat session 里附件没进 LLM 上下文，router 只按文本判断 | Runtime 上下文组装只塞文本 | 用户手测 | 中 | wire mock（`dev/e2e/mock_openai.py`） | | 待补 |
| 14 | `list_tasks` 传 50 直接触发上下文压缩（返回全量 task 含 submit 长文） | pm MCP 工具返回体过大 | 用户手测 | 强 | smoke | | 待补 |
| 15 | 点 usage 菜单手动压缩后，摘要显示用的 model 是精简模型、模式不是 `context_compress`（怀疑工具压缩没生效） | Runtime 压缩链路选择 | 用户手测 + 日志 | 强 | wire mock（断言出站 model 与落库 usage 行 mode/model） | | 待补 |
| 16 | 两个压缩模型 + fallback 都失败报错（怀疑后两个 fallback 没执行） | Runtime/Router provider fallback 链 | 用户手测 + 日志 | 强 | wire mock 故障注入（`{"fault": {"kind": "rate_limit", "retry_after": N}}`，断言请求按序到达） | | 待补 |
| 17 | 频繁 `image_read` 掉缓存命中率 | 行为统计 | 用户手测 | 弱 | eval / 指标，不入 E2E | — | 保持手工 |

## D. 其它（UI 层）

| # | 现象 | 根因层 | 当时如何发现 | 可自动化 | 去处 | test_id | 状态 |
|---|---|---|---|---|---|---|---|
| 18 | markdown 文件链接带行号首次点击定位 | 前端 | 用户手测 | 弱 | L3（见文末 L3 清单） | `ChatMarkdown.test.tsx`（链接解析）、`case3-line-link.spec.ts`（`apps/acowork-desktop/e2e`，首次点击的真实编辑器定位） | 已有 |
| 19 | 模型超时点 retry 出渲染风暴 | 前端帧预算 | render-health 探针（30/s 阈值） | 中 | L3（见文末 L3 清单）+ 组件测试 | `turnProbeLoop.regression.test.tsx`（一次发送 = 一次 `GET /turns` 的回归）、`RenderHealthCapsule.test.tsx`（探针判定）、`case4-retry-storm.spec.ts`（`apps/acowork-desktop/e2e`） | 已有 |
| 20 | 群聊记录弹层翻页后定位不到消息 | 虚拟列表滚动定位 | 用户手测 | 弱 | 保持手工（flaky 成本 > 收益） | — | 保持手工 |
| 21 | 自定义头像首次点击不生效 / 退出登录后主题变 light / PM 子任务 dialog 点 X 关父 dialog | 前端状态机 | 用户手测 | 中 | 组件测试 | | 待补 |
| 22 | 附件胶囊不可点击（→组件测试）/ 风格不统一（→设计评审）；TO 胶囊显示 id 而非名字（→组件测试 + store 级测试） | 前端 | 用户手测 | 强 | 组件测试 | `AttachmentCapsule.test.tsx`、`attachmentChipUnity.test.tsx`、`GroupChatPanel.toChip.test.tsx` | 已有 |
| 23 | relay 不可达降级（`relay_url` 指 closed port，N ms 内进错误态） | Gateway relay client | 用户手测 | 强 | smoke | | 待补 |

同行的另一半：**真机 mobile 经公网 relay 不可达** 判为弱，不入 E2E。

## L3 清单（需要真实桌面 / 真机，自动化成本高于收益）

四条都由 `apps/acowork-desktop/e2e/*.spec.ts` 守着：Playwright 驱动 app 自己的
Vite dev server，`e2e/l3.html?case=N` 挂真实组件与真实 store，唯一的桩是 Gateway
线（`e2e/gateway-stub.ts`）和 Tauri 全局垫片（`e2e/shim/tauri-globals.js`）。
怎么跑、端口与前提：`apps/acowork-desktop/e2e/README.md`（`npm run test:e2e`）。

1. 群聊点「查看执行」一直 loading 进不去（第 7 行）——`case1-view-run.spec.ts`
2. 执行 session 气泡显示发起方（第 6 行）——`case2-exec-initiator.spec.ts`
3. markdown 文件链接带行号首次点击定位（第 18 行）——`case3-line-link.spec.ts`
4. 超时后点 retry 不破 30/s 帧预算（第 19 行）——`case4-retry-storm.spec.ts`，
   断言就是探针本身（`apps/acowork-desktop/src/lib/renderHealth.ts`，阈值 30/s）

这四条要的还是真实浏览器里的时序与布局，不是进程生命周期。**尚未接进 CI**
（无头跑约 11 s，建议形态见 e2e/README.md 末节：nightly 独立 job + PR 按 label）。

## 已知缺口

- **node 不上报 build stamp，第 5 行的守卫管不到它。** `test_tc_boot_01_build_stamps`
  核对的清单是 gateway + runtime + `embed/pm/doc/memory/user` 五个 sidecar，node 不在
  里面：它只能走 proto `NodeInfo` 加字段，而加字段要连带改所有测试夹具，成本远高于这
  一轮。后果是"Gateway 是新编译的、Node 还是旧的"这一种混版本抓不到——所以 node 相关
  的用例失败时，先把 node 单独 `cargo build -p acowork-node` 重编一遍再看。
- **embed 可能是另一套 install 的进程。** `/api/services/diagnose` 里 `pid` 为 0 表示
  这个服务不是本 Gateway 起的（常见的是一台机器上两套安装共用那个 18084 端口）。它的
  二进制不属于当前这棵树，守卫按"非本树二进制"跳过：既不算通过也不算失败，只在日志里
  留一行 `externally started on :PORT — not this tree's binary`。判据是"每个本树进程
  都来自这个 commit"，不是"这台机器上所有进程都来自这个 commit"。
