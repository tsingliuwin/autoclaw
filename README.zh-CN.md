# AutoClaw 🦞

[![NPM Version](https://img.shields.io/npm/v/autoclaw.svg?style=flat-square)](https://www.npmjs.com/package/autoclaw)
[![NPM Downloads](https://img.shields.io/npm/dm/autoclaw.svg?style=flat-square)](https://www.npmjs.com/package/autoclaw)
[![GitHub](https://img.shields.io/badge/GitHub-Repository-blue?logo=github&style=flat-square)](https://github.com/tsingliuwin/autoclaw)
[![License](https://img.shields.io/npm/l/autoclaw.svg?style=flat-square)](https://github.com/tsingliuwin/autoclaw/blob/main/LICENSE)
[![Safety](https://img.shields.io/badge/Safety-Notice-yellow?style=flat-square)](./SAFETY.md)
[![PRs Welcome](https://img.shields.io/badge/PRs-welcome-brightgreen.svg?style=flat-square)](http://makeapullrequest.com)

**稳定、高工程化、易规模化：专为无界面系统设计的高效自动化 Agent 框架。**

[English](./README.md) | 简体中文

---

🔗 **GitHub 仓库**: [https://github.com/tsingliuwin/autoclaw](https://github.com/tsingliuwin/autoclaw)

---

AutoClaw 是一款针对 **“无界面系统” (Headless Systems)** 的高稳定性自动化 Agent 开源框架。

相比于 OpenClaw 等需要“看屏幕”的 Agent（如视觉解析），AutoClaw 采用纯指令驱动，具有更强的**工程化**属性、更高的**稳定性**，以及极易**规模化**的特点。它专为在各种复杂环境中执行确定性的自动化任务而设计——无论是本地服务器、CI/CD 流水线，还是成千上万个容器节点。

## 为什么选择 AutoClaw?

- 🐳 **Docker 友好**: 专为容器化环境设计，无 GUI 依赖，极致轻量（Node.js/Alpine 友好）。
- 🚀 **更强工程化 (Better Engineering)**: 并非依赖不稳定的视觉识别，而是通过系统 API 和 Shell 指令精准操作，确保任务执行的确定性。
- 🛡️ **高稳定性 (Superior Stability)**: 摆脱了图形界面渲染、屏幕分辨率、网络延迟对视觉识别的影响，即便在极端的 Headless 环境下也能稳定运行。
- 📈 **易于规模化 (Massive Scalability)**: 低资源占用使得你可以同时编排成千上万个 Agent 实例（如在 Kubernetes 集群中），实现真正的自动化蜂群。
- 🔌 **集群就绪 (Swarm Ready)**: 无状态设计，支持通过 K8s、Docker Swarm 或简单的 Shell 脚本进行大规模调度。
- 🧩 **可扩展集成**: 内置支持网页搜索 (Tavily)、邮件发送 (SMTP) 以及通知钩子 (飞书、钉钉、企业微信)。

## 特性

- 📜 **无头执行 (Headless Execution)**: 无需图形界面，纯终端运行。核心流程仅依赖 Shell 与文件操作；可选的网页工具在无头 Chromium 中运行。
- 🤖 **非交互模式**: 支持自动化标志（`-y`, `--no-interactive`），完美适配零干预的自动化流程。
- 📂 **全方位控制 (Universal Control)**: 从基础的文件 I/O 到复杂的系统管理。
- 🐝 **批处理模式**: 交给它一份 JSONL 清单,每个任务在全新的隔离 Agent 中执行——支持并发、`--resume` 断点续跑与增量落盘,适合长时间的无人值守运行。
- 📦 **技能**: 可移植的 `SKILL.md` 能力包(内置三个),把说明、脚本与模板打包在一起。
- 🖥️ **后台进程**: 后台启动长期命令(开发服务器、watcher)并轮询输出,不阻塞任务运行;闸门与前台 shell 命令完全一致。
- 🛡️ **安全护栏**: 确认闸、破坏性命令闸、凭据文件防线、步数上限、墙钟超时与 API 重试——为没有人看着的机器而设计。
- 🧠 **上下文感知 (Context Aware)**: 提供精确的操作系统与时间上下文，正确处理"今天"、"下周一"等相对时间。
- 🌐 **网页搜索**: 集成 Tavily，支持实时信息检索。
- 🌍 **网页阅读与截图**: 提取文章正文、截取页面图片（需先执行 `npx playwright install chromium`）。
- 🎨 **图像生成**: 通过任意 OpenAI 兼容的图像接口生成图片（兼容 DALL-E）。
- 🖼️ **确定性图像渲染** (`render_image`): HTML + Tailwind 模板直接渲染为 PNG/JPEG/WebP/SVG,并支持动图(由 CSS `@keyframes` 采样的动画 WebP/GIF/APNG)。完全离线、无浏览器、毫秒级渲染——适合 OG 分享卡、横幅、徽章、数据卡片等对文字与排版精度有要求的场景。
- 📄 **PDF 渲染** (`render_pdf`): HTML 模板直接渲染为分页 PDF，文字可选中、页眉页脚逐页重复、支持页码计数。完全离线、无浏览器——适合发票、报表、证书等结构化文档。
- 🕒 **时间精准**: 内置工具获取精确系统日期和时间，确保正确的时间上下文。
- 📧 **通讯能力**: 自动发送电子邮件并将通知推送至聊天群组。

## 技术栈
- **运行时**: Node.js
- **语言**: TypeScript
- **框架**: Commander.js
- **UI**: Inquirer (交互), Chalk (样式), Ora (加载动画)
- **AI**: OpenAI SDK（任意 OpenAI 兼容端点：DeepSeek、Kimi、Qwen、GLM、Ollama 等）
- **网页工具**: Playwright（无头 Chromium，用于 `read_website` / `take_screenshot`）
- **渲染引擎**: Takumi（Rust 引擎，经原生绑定驱动 `render_image` / `render_pdf`，无需浏览器）

## 安装

### 用户安装
通过 npm 全局安装：
```bash
npm install -g autoclaw
```

### 开发安装
1.  克隆仓库：
    ```bash
    git clone https://github.com/tsingliuwin/autoclaw.git
    cd autoclaw
    ```
2.  安装依赖：
    ```bash
    npm install
    ```
3.  构建项目：
    ```bash
    npm run build
    ```
4.  全局链接 (可选)：
    ```bash
    npm link
    ```

## 快速上手

1.  **配置**: 运行交互式设置向导以配置您的 API 密钥和集成插件。向导会现场做连接测试(失败映射到最可能出错的字段:401=key 错、404=URL 错、400=模型名错),并能拉取服务商的模型列表供你直接选择。
    ```bash
    autoclaw setup
    ```
2.  **运行**: 在交互模式下启动 Agent。
    ```bash
    autoclaw
    ```

## 使用方法

### 交互模式
直接运行 `autoclaw` 进入对话循环。
```bash
autoclaw
> 列出 src 文件夹中所有的 TypeScript 文件。
```
交互命令：`exit` / `quit` 退出；`/view` 用分页器查看上一次工具的完整输出——超过 20 行的工具输出会在屏幕上折叠，并保存到 `~/.autoclaw/output/`。

### 无头模式 (一次性任务)
执行单个指令后立即退出。
```bash
autoclaw "检查磁盘使用情况并将报告保存到 usage.txt" --no-interactive
```
退出码向编排器报告结果：`0` 完成，`1` 硬性失败（如 API 错误），`2` 任务未完成（触发步数上限或 `taskTimeoutMs` 墙钟超时）。

### 机器可读输出 (--json)
加 `--json` 后，stdout 每行输出一个 JSON 事件（run_start、tool_call、tool_result、usage、run_end）；面向人的进度输出不再显示，工具自己打印的内容改走 stderr，stdout 始终保持机器可读。
```bash
autoclaw "执行部署并汇报" -y -n --json
```
Token 用量仅在设置 `AUTOCLOW_INCLUDE_USAGE=1`（或 `true`）时才收集——这是可选项，因为并非所有 OpenAI 兼容端点都接受 `stream_options.include_usage`。

### 批处理模式 (蜂群工人)
把 JSONL 任务清单交给 AutoClaw；每个任务在全新的隔离 Agent 中执行（任务之间上下文互不污染），结果逐行写入 JSONL 文件：
```bash
autoclaw batch tasks.jsonl -y                          # 结果 -> tasks.results.jsonl
autoclaw batch tasks.jsonl -o out.jsonl --fail-fast
```
清单每行为 `{"id": "...", "task": "..."}`——`id` 可省略（默认 `task-N`）；空行和 `#` 注释行会跳过。可选的每任务覆盖项：`maxSteps`、`taskTimeoutMs`、`model`、`provider`。不是合法 JSON 或缺少 `task` 的行会作为一个出错任务保留（结果行里带 `error`），而不是被丢弃，因此结果文件覆盖清单里的每一个任务。

单个任务失败不会中断批次（需要中断用 `--fail-fast`）。全部完成时进程退出 `0`，否则 `1`，cron 和 K8s Job 由此感知批次成败。任务输出保持人类可读——结果文件才是机器可读契约，含每个任务的 `status`、`steps`、`message`、`error`、`usage`。每条结果在对应任务完成的瞬间即追加落盘，批次中途崩溃或被杀也已保住全部已完成的结果。无终端环境下不带 `--yes` 跑 batch 会先打警告：所有 shell 命令（无论前台还是后台启动）都会被拒绝（文件/网页类工具不受影响）。

长批次可以中途停、从断点继续，也可以本地并行：
```bash
autoclaw batch big.jsonl -y --resume        # 跳过结果文件中已完成的任务
autoclaw batch big.jsonl -y -c 4            # 最多 4 个任务并行
```
未执行的任务不会出现在结果文件里，所以 `--fail-fast` 之后接 `--resume` 就是天然的重试循环。Ctrl+C 中断批次时进程以退出码 `130` 结束，已完成的结果留在文件里供下次 `--resume` 使用。`-c 2` 及以上时，每任务的详细进度不再显示，stdout 只保留每任务一行摘要（工具自己打印的内容仍走 stderr），并发输出不再交错。

由于模型端点就是一个普通的 `OPENAI_BASE_URL`,AutoClaw 还可以直接充当 agentic RL 框架（如 [Agent Lightning](https://github.com/microsoft/agent-lightning)）的 rollout harness：把该环境变量指向训练网关，每个 batch 任务即成为带完整工具的 rollout，双方都无需改一行代码。

AutoClaw 同时会自动给提示词瘦身：可选工具（网页搜索、邮件、群通知、图像生成）只在凭据配置后才会注册进工具定义；长循环中较早的工具结果会被替换为短摘要。`~/.autoclaw/output/` 里的工具输出保留 7 天后自动清理，本地运行日志超过 2 MB 自动轮转——无人值守的蜂群不会慢慢撑满磁盘。

### 技能（可移植能力包）
AutoClaw 支持 `SKILL.md` 技能包——与 WorkBuddy 技能商店相同的格式，一份技能包既能在 AutoClaw 内运行，也能发布到其它平台。system prompt 里每个技能只占一行清单；任务匹配时 agent 才去读取该技能的 `SKILL.md` 并照做，全程走普通的文件与 shell 工具。技能没有特权运行时：脚本与其它任何命令一样，都要经过确认闸、破坏性命令闸、沙箱与步数上限。

作用域（同名后者遮蔽前者）：内置 `skills/`（随 npm 包发布）→ `~/.autoclaw/skills/` → `.autoclaw/skills/`。

```bash
autoclaw skill list                     # 列出发现的技能(含作用域与版本)
autoclaw skill install <zip|目录|https地址>  # 安装到 ~/.autoclaw/skills/(含 zip-slip 防护)
autoclaw skill install <目标> -p         # 改装到 .autoclaw/skills/(提交进仓库即可与团队共享)
autoclaw skill remove <name>            # 移除用户级技能(内置技能受保护)
autoclaw skill pack <目录>               # 打包为商店上传 zip(默认 <name>-skill-<version>.zip,SKILL.md 位于 zip 根目录)
```

安装兼容任意 SKILL.md 格式的第三方包：本地目录、本地 zip 或 https 下载地址均可。对第三方布局差异做了容错（SKILL.md 位于 zip 根部、普通文件夹、`skills/<name>/` 包装、macOS 的 `__MACOSX`/`.DS_Store` 垃圾文件），并且始终按技能 frontmatter 的 `name` 安装，保证发现与清单的一致性。

内置三个技能，分层协作：[`code2media`](skills/code2media/SKILL.md)（代码转多媒体）是通用渲染引擎——独立 Node 脚本把任意 HTML 变成图片/SVG/分页 PDF/动图；[`poster-maker`](skills/poster-maker/SKILL.md)（海报生成器）与 [`invoice-maker`](skills/invoice-maker/SKILL.md)（发票生成器）是独立优化的场景技能，各自沉淀了平台尺寸表、票据版式规范与质量清单。同一个 zip 可直接发布到任何兼容 SKILL.md 的商店。技能与 batch 模式天然组合：清单里一行 `{"id":"inv-042","task":"用 invoice-maker 技能根据 orders-042.json 生成发票 invoices/042.pdf"}` 就能让一个隔离的 swarm worker 跑同一个技能。

### 实战配方

Linux 定时巡检（crontab）：
```cron
0 9 * * * autoclaw batch /opt/ops/daily.jsonl -y -n --resume >> /var/log/autoclaw.log 2>&1
```

Windows 计划任务：
```bash
schtasks /create /tn "AutoClaw Daily" /tr "autoclaw batch C:\ops\daily.jsonl -y -n" /sc daily /st 09:00
```

一个清单内的流水线——前一个任务写文件,后一个任务读：
```jsonl
{"id": "sweep", "task": "检查磁盘与关键服务状态,报告写入 report/sweep.md"}
{"id": "notify", "task": "读取 report/sweep.md,用三句话总结后推送到飞书"}
```

新机器或 CI 环境自检：
```bash
autoclaw doctor   # 退出 0 = 就绪;退出 1 = 打印缺失项
```

### 自动确认 (CI/CD)
不带 `-y` 时，agent 想执行的每一条命令——无论是 `execute_shell_command` 还是 `start_background_process`——都会在交互式终端上请求确认。没有终端时（cron、CI、管道），命令会被直接拒绝，而不是卡在无人应答的提示上。`-y` 会预先批准全部命令（危险操作，请谨慎使用或在沙箱环境下运行）：
```bash
autoclaw "将 src/index.ts 重构为使用 ES 模块" -y
```

### CLI 选项
- `-m, --model <model>`: 指定 LLM 模型 (默认: `gpt-5.6`)。
- `-P, --provider <name>`: 使用 provider 预设 (见 [Provider 预设](#provider-预设))。
- `-n, --no-interactive`: 处理完初始查询后退出 (无头模式)。
- `-y, --yes`: 自动确认命令执行 (Shell 命令与后台启动);其它工具从不询问。
- `--allow-dangerous`: 允许 `-y` 直接执行内置安全闸拦截的明显破坏性命令 (rm -rf、format、shutdown 等)。
- `--json`: 在 stdout 输出 NDJSON 事件流 (供编排器使用,配合 `-n`)。

### 诊断
`autoclaw doctor` 无头完成全面自检,逐项打印 ✓/✗:配置文件、解析出的 provider/baseUrl/model、API key、真实连接测试、解析出的 shell、已注册工具、发现的技能(损坏/被跳过的技能目录会显示出来)、playwright 浏览器状态。退出 `0` = 就绪,`1` = 有关键项失败(会打印是哪项)。适合 CI 或新机器。

### 沙箱
命令执行可通过 `config.sandbox` / `AUTOCLOW_SANDBOX` 加以约束(词汇借鉴自 DeepSeek Harness):
- `danger-full-access`(默认):命令不受约束地运行。
- `workspace-write`:命令只能在当前工作目录和 `/tmp` 内写入。
- `read-only`:命令无法在任何位置写入。

该策略同时作用于 `execute_shell_command` 与 `start_background_process`。后端:Linux 使用 bubblewrap(`apt install bubblewrap`),macOS 使用 `sandbox-exec`。**Windows 暂无后端**——非默认模式会"失败关闭"(直接拒绝命令并给出明确错误),而不是假装约束;在 Windows 上请暂用 `danger-full-access`。此词汇不约束读取与网络。

### Provider 预设
AutoClaw 可对接任意 OpenAI 兼容端点。内置预设可自动填好 Base URL 和默认模型：
```bash
autoclaw -P deepseek "检查磁盘使用情况并保存报告" -y -n
```
可用预设：`openai`、`deepseek`、`moonshot` (Kimi)、`dashscope` (Qwen)、`zhipu` (GLM)、`ark` (火山方舟)、`siliconflow` (硅基流动)、`openrouter`、`ollama` (本地)。模型仍可用 `-m` 或配置覆盖。未设置 `OPENAI_API_KEY` 时，会自动读取各家自己的环境变量 (如 `DEEPSEEK_API_KEY`、`MOONSHOT_API_KEY`、`DASHSCOPE_API_KEY`、`ZHIPU_API_KEY`、`ARK_API_KEY`、`SILICONFLOW_API_KEY`、`OPENROUTER_API_KEY`)。

## 配置

AutoClaw 使用层级配置系统。

**优先级排序 (从高到低):**
1.  **CLI 参数**: (例如 `-m gpt-5.6`)
2.  **环境变量**: (`OPENAI_API_KEY`、`AUTOCLOW_*` 等；`.env` 文件只从 `~/.autoclaw/.env` 读取——项目目录下的 `.env` 不会被加载)
3.  **项目配置**: (当前目录下的 `./.autoclaw/setting.json`)
4.  **全局配置**: (`~/.autoclaw/setting.json`)

### 支持的配置键 (JSON)
- `provider`: Provider 预设名 (如 `deepseek`)。
- `apiKey`: 您的 OpenAI API 密钥。
- `baseUrl`: 自定义 API 基础地址 (例如 DeepSeek 或本地 LLM)。
- `model`: 默认使用的模型。
- `imageApiKey`、`imageBaseUrl`、`imageModel`: 单独的图像生成服务;密钥与 Base URL 缺省回退到主配置,默认模型为 `dall-e-3`。请求默认值:`imageSize`（`1024x1024`）、`imageQuality`（`standard`）、`imageStyle`（`vivid`）、`imageN`（`1`）。
- `includeUsage`: 设为 `true` 时向 API 请求 token 用量（可选开启;等同于 `AUTOCLOW_INCLUDE_USAGE`）。
- `maxSteps`: 单任务最大 LLM 轮数，超出后自动停止 (默认: `25`)。
- `shellTimeout`: Shell 命令超时时间（毫秒）(默认: `120000`)。
- `taskTimeoutMs`: 单任务整体墙钟超时（毫秒，默认关闭；会中断进行中的 API 调用并以 `timeout` 状态停止）。
- `sandbox`: 约束 shell 命令（`read-only`、`workspace-write`、`danger-full-access`；默认 `danger-full-access`）。
- `skillsEnabled`: 设为 `false` 关闭技能系统（默认开启）。
- `shell`: 强制 `execute_shell_command` 使用的 shell (`bash`、`powershell`、`cmd`、`sh`；默认自动检测——Windows 上优先 Git Bash > PowerShell > cmd)。
- `tavilyApiKey`: Tavily 网页搜索的 API 密钥。
- `smtpHost`, `smtpPort`, `smtpUser`, `smtpPass`, `smtpFrom`: SMTP 邮件设置。
- `feishuWebhook` / `feishuKeyword`、`dingtalkWebhook` / `dingtalkKeyword`、`wecomWebhook` / `wecomKeyword`: 通知钩子地址及其安全关键词。

### 项目级配置示例
在 `.autoclaw/setting.json` 创建文件：
```json
{
  "model": "gpt-5.6",
  "baseUrl": "https://api.deepseek.com/v1"
}
```

> **⚠️ 安全警告**: 如果您在 `.autoclaw/setting.json` 中存储了 `apiKey` 或机密信息，请务必将 `.autoclaw/` 添加到您的 `.gitignore` 文件中，以防泄露！

### 环境变量
- `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENAI_MODEL`: 主模型设置。
- `AUTOCLOW_PROVIDER`: 未传 `-P` 时使用的 provider 预设。
- `AUTOCLOW_MAX_STEPS`, `AUTOCLOW_SHELL_TIMEOUT`: 稳定性限制（单任务最大轮数；Shell 超时毫秒数）。
- `AUTOCLOW_TASK_TIMEOUT_MS`: 单任务整体墙钟超时（毫秒）。
- `AUTOCLOW_SANDBOX`: 约束 shell 命令（`read-only`、`workspace-write`、`danger-full-access`）。
- `AUTOCLOW_SHELL`: 强制 shell 命令使用的 shell (`bash`、`powershell`、`cmd`、`sh`)。
- `AUTOCLOW_INCLUDE_USAGE`: 设为 `1`/`true` 时向 API 请求 token 用量（可选开启）。
- `TAVILY_API_KEY`, `SMTP_HOST`/`SMTP_PORT`/`SMTP_USER`/`SMTP_PASS`, `FEISHU_WEBHOOK`/`FEISHU_KEYWORD`, `DINGTALK_WEBHOOK`/`DINGTALK_KEYWORD`, `WECOM_WEBHOOK`/`WECOM_KEYWORD`: 工具凭据，可作为 setup 的替代方式。

## 集成功能

### 网页搜索 (Tavily)
如果您在设置中提供了 Tavily API 密钥，AutoClaw 可以搜索网页。
- **示例**: "搜索最新的 Node.js 发布说明。"

### 邮件 (SMTP)
配置 SMTP 设置以允许 Agent 发送邮件。
- **示例**: "向 user@example.com 发送一封包含日志文件摘要的邮件。"

### 通知 (飞书/钉钉/企业微信)
配置 Webhook 以在团队聊天应用中接收警报或报告。
- **示例**: "在飞书上通知团队构建已完成。"

### 日期与时间
内置工具为 Agent 提供当前系统时间，确保准确处理相对时间请求。
- **示例**: "今天是几号？" 或 "提醒我下周一检查日志。"

### 确定性渲染 (Takumi)
`render_image` 将 HTML 模板渲染为精确的图像——PNG、JPEG、WebP 或矢量 SVG——全程离线，不依赖浏览器或 AI 模型。`render_pdf` 将 HTML 模板渲染为分页 PDF，文字可选中，页眉/页脚逐页重复，并支持 `<span class="pageNumber">` / `<span class="totalPages">` 页码计数。模板样式支持内联 CSS、`<style>` 块，或通过 `tw` 属性使用 Tailwind v4 工具类（`<div tw="w-full h-full bg-blue-500">`）；普通 `class` 属性仅匹配常规 CSS 选择器。两个工具都会自动探测常见系统字体（含中日韩与 Emoji）；也可通过 `font_paths` 注册指定字体文件。

典型工作流——用自然语言描述任务，模板由 agent 自己编写：

```bash
# 博客 SEO:为每篇文章生成 OG 分享图
autoclaw "读取 content/posts/ 下每篇 .md 的标题和摘要,为每篇文章渲染一张 OG 分享图(1200x630)到 public/og/" -y -n

# 财务/电商:从订单表批量生成 PDF 发票并邮件发送
autoclaw "读取 orders.csv,为每个订单生成 PDF 发票保存到 invoices/(A4,页脚带页码),然后把每张发票邮件发送给该行记录的客户邮箱" -y

# 培训/HR:为学员名单批量生成结业证书
autoclaw "读取 attendees.json,为每位学员渲染一张结业证书(1414x1000)保存到 certs/,编号从 AC-2026-0001 起" -y -n

# cron/CI 定时报告:输出确定——相同输入得到完全相同的 PDF,可做校验
autoclaw "汇总本周 nginx 访问日志,生成一页 A4 的 PDF 流量周报(含指标表格),保存为 report.pdf" -y -n
```

集群规模用 batch 模式——每个任务在隔立的 agent 中渲染:

```bash
cat > render-jobs.jsonl <<'EOF'
{"id": "og-001", "task": "为 post-001.md 渲染 OG 分享图到 public/og/001.png"}
{"id": "og-002", "task": "为 post-002.md 渲染 OG 分享图到 public/og/002.png"}
EOF
autoclaw batch render-jobs.jsonl -y -c 4
```

选型提示:需要精确文字、排版与品牌一致性(卡片、横幅、徽章、文档)时用 `render_image` / `render_pdf`;艺术创作、照片类图像用 `generate_image`。模板中的 Emoji 默认从 Twemoji CDN 在线获取,完全离线的环境请让模板保持纯文本。

可运行案例与渲染效果预览:[examples/render](examples/render/README.zh-CN.md)(OG 分享卡、社媒海报、KPI 指标卡、周报 PDF、SVG 徽章、证书、动图、多页采购订单——`agent-run/` 下还有一次真实 agent 无头运行的产物)。同一能力也打包成了可移植的 [WorkBuddy 技能](skills/code2media/SKILL.md)(`code2media-skill-1.3.0.zip`):一个独立 Node 脚本,任何装有 Node >= 20.19 的机器都能把 HTML 渲染成图片/SVG/PDF/动图。

## Docker 支持

### 构建与运行
仓库自带多阶段构建的 `Dockerfile`（node:22-alpine，跳过浏览器下载保持镜像苗条）。容器内直接运行无头一次性任务，配合目录挂载操作当前目录：
```bash
docker build -t autoclaw .
docker run --rm -v "$PWD":/workspace -w /workspace -e OPENAI_API_KEY=sk-... autoclaw "检查磁盘使用情况并保存报告" -y -n
```
注意：默认镜像中未内置浏览器，基于浏览器的工具（`read_website` / `take_screenshot`）不可用——它们会返回友好的安装提示，而不是报错崩溃。内置技能同样没有复制进镜像（它们随 npm 包分发）；要在容器里使用，请把仓库的 `skills/` 目录挂载到 `/app/skills`（在上面的命令里加上 `-v "$PWD/skills":/app/skills:ro`）。

### 截图与渲染输出中的中文显示问题
在 Docker 容器（尤其是 Alpine 或 Debian Slim）中运行时，网页截图中的中文可能会显示为方块（"豆腐块"）。表情符号（如 🔥）也可能显示为方块。`render_image` / `render_pdf` 输出中包含中日韩文字时同样受影响。

**解决方案:** 在容器中安装 CJK（中日韩）和 Emoji 字体。渲染工具会自动探测同一批字体路径，因此安装这些字体包可以同时修复截图与渲染输出的中文显示。

**Debian/Ubuntu:**
```bash
apt-get update && apt-get install -y fonts-noto-cjk fonts-wqy-zenhei fonts-noto-color-emoji
```

**Alpine Linux:**
```bash
apk add font-noto-cjk font-noto-emoji
```

## 开源协议

MIT

## 贡献指南

欢迎贡献！请随时提交 Pull Request。

1.  Fork 本项目
2.  创建您的特性分支 (`git checkout -b feature/AmazingFeature`)
3.  提交您的更改 (`git commit -m 'Add some AmazingFeature'`)
4.  推送至分支 (`git push origin feature/AmazingFeature`)
5.  开启一个 Pull Request

---
GitHub: [https://github.com/tsingliuwin/autoclaw](https://github.com/tsingliuwin/autoclaw)