---
name: Bug report
about: 报告 PadLend 的问题（请先脱敏再上传日志）
title: "[bug] "
labels: bug
---

## 环境

- PadLend 版本（托盘「关于 PadLend…」或 exe 属性 → 详细信息）：
- Windows 版本（winver）：
- 平板型号 / Android 版本：
- 连接方式：USB / 无线 adb（如无线，勿贴完整 IP 或配对码）
- 安装形态：安装器 / zip / 源码运行

## 复现步骤

1.
2.
3.

## 期望行为 / 实际行为

## 日志与诊断包

优先使用应用内已脱敏的诊断包：顶栏右侧菜单（⋯）→ **「运行诊断…」** → 采集完成后点 **「导出 zip…」**，
把生成的 `padlend-diagnostics-*.zip` 附在本 issue（只含 `diagnostics.txt` 与 `README.txt`，不含日志和配置）。

只有诊断包不足以定位问题时，再通过托盘菜单 **「打开日志目录…」** 取 `service.log` / `shell.log`；
配置 `config.yaml` 位于 `%APPDATA%\PadLend\`，与日志目录不是同一处，且没有所谓“诊断副本”。应用不会自动生成该副本，请不要无条件上传原始配置。

**上传前必须脱敏**：
- 删除/打码 Android 设备序列号、无线 adb 的 IP:端口、配对码；
- 删除/打码用户名、计算机名、安装路径中的个人信息；
- 如日志包含屏幕内容或应用名，请确认可以公开。

> 提示：PadLend 日志默认不记录按键内容与剪贴板内容；如发现敏感内容请先删除再上传。

## 其他

（截图、录屏、是否稳定复现等）
