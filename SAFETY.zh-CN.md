# 安全声明

[English](SAFETY.md) | 简体中文

## AutoClaw 能做什么

AutoClaw 会执行模型生成的 shell 命令、读写文件、下载网页、访问网络、发送邮件并推送群通知。它为无人值守而设计(`-y -n`),这意味着**每条命令执行前没有人工审核**。

## 现状

AutoClaw 未经过安全审计。错误的模型输出、缺陷、配置错误或恶意输入(包括网页、仓库文件或工具结果中携带的提示词注入)可能损坏主机、修改或删除文件、泄露数据或凭据。

## 内置缓解措施 —— 及其边界

| 措施 | 做什么 | 不做什么 |
| --- | --- | --- |
| 危险命令闸 | 即使 `-y` 也拒绝明显破坏性命令(`rm -rf`、`format`、`shutdown` 等) | 不是完备黑名单,新型破坏性命令可能通过 |
| 确认闸 | 不带 `-y` 时,每条命令(无论是 `execute_shell_command` 还是 `start_background_process`)都要在已连接的终端上获得批准 | 只覆盖命令执行——文件、网页、邮件、通知类工具从不询问。无人值守的运行没有终端,要执行命令就必须带 `-y`,此时没有任何人工审核 |
| 敏感路径防线 | `read_file`/`write_file` 拒绝 AutoClaw 自身凭据存储与 `.env*` 文件 | `execute_shell_command` 仍可读取这些路径——防线提高门槛,不是硬边界 |
| 沙箱(`workspace-write` / `read-only`) | Linux:Landlock 限制命令可写的位置,seccomp 可以禁网,资源限制约束内存、CPU 和进程数(内核没有 Landlock 时,在装有 bubblewrap 的情况下回退到它)。Windows:命令以低完整性令牌在 Job Object 中运行,AutoClaw 退出时整棵进程树随之结束,内存、CPU 和进程数上限同样生效。macOS:`sandbox-exec` 加资源限制 | Linux 上不限制读取;Windows 上无法禁止联网(那里的 `sandboxNet: false` 会被拒绝执行);Windows 上沙箱内的命令用 PowerShell 或 cmd 运行;Linux 上的上限按用户计算,进程数上限统计该用户运行的一切。macOS 后端只做过编译检查,还没有在 Mac 上运行过 |
| 联网开关与资源上限 | `sandboxNet: false` 让沙箱内的命令完全无法联网(Linux);`maxMemoryMb`、`maxCpuSeconds`、`maxProcesses` 防止一个失控任务拖垮整台机器 | 只在沙箱模式下生效:默认的 `danger-full-access` 什么也不限制 |
| 步数上限 / 墙钟超时 | 限制运行的时长与深度 | 不判断预算内发生了什么 |
| 工具结果修剪 | 防止超长输出淹没模型上下文 | 不净化内容 |
| 运行日志 | 记录发生的一切供事后排查 | 只记录在本地,不是审计服务 |

`--allow-dangerous` 会关闭危险命令闸。带此参数运行时,只有当你同时信任任务本身以及任务所能读到的所有内容时,才视为可信。

沙箱是操作系统层面的边界,不是虚拟机:被它约束的进程看到的仍是和 AutoClaw 相同的文件系统和网络。对于绝不能看到宿主机的负载,请把 AutoClaw 放进容器或虚拟机里运行——AutoClaw 自己的默认设置(`danger-full-access`)不做任何约束。

## 负责任的使用

- 以任务所需的最小权限和文件访问范围运行;对不可信工作负载,优先使用一次性容器或虚拟机,并在其中使用 `workspace-write` 和 `sandboxNet: false`。
- 对 AutoClaw 可写的任何内容保留备份。
- `~/.autoclaw/setting.json` 里只放任务需要的凭据(每项集成都是可选的)。
- 无人值守运行后查看 `~/.autoclaw/logs/runs.jsonl`。
- 启动前可用 `autoclaw doctor` 检查实际生效的配置。

## 免责声明

AutoClaw 基于 MIT 许可证提供,不附带任何形式的保证。使用风险由你自行承担。
