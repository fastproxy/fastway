# 固定隐私模式逐轮数据

用 [verify.py](verify.py) 检查轮次、计数和媒体摘要，再对照[固定隐私模式报告](../privacy-validation.zh-CN.md)中的中位数与范围。先按平台和链路条件分组，保留 CSV 中的原始模式标签。

在本目录运行以下命令。脚本只读本地数据。摘要不包含逐包时序、音视频内容、证书或密钥。

```sh
python3 -B verify.py
```

## 通话

`calls.csv` 的每行是一次双向通话，`round` 在同一条件和码率下配对。基线为 `baseline`，两个新模式为 `privacy-wg` 和 `privacy-h3`。

| 字段 | 含义 |
| --- | --- |
| `bitrate` | 视频目标码率，单位为 kbit/s |
| `cold_ms`、`rtc_ms` | 转发首次回显与预热后的 WebRTC 建连耗时 |
| `setup`、`tx`、`rx` | 虚拟网卡建连阶段双向字节、媒体阶段上行和下行字节 |
| `cpu_ms` | 媒体及收尾阶段 Fastway 客户端核心进程 CPU 时间 |
| `visible` | 通话结束且应用关联仍有效时，控制接口返回的连接条数 |

`up` 是客户端发往合成目标，`down` 是反向。每个方向都有 `audio` 和 `video`，例如 `up_audio_p95_ms` 是上行语音收到的包的单向延迟 P95。

| 后缀 | 含义 |
| --- | --- |
| `sent`、`confirmed`、`missing` | 原始 RTP 包数、含补收的有效包数和最终缺失包数 |
| `frames`、`incomplete`、`late`、`longest_bad_run` | 帧总数、缺片帧数、迟到的完整帧数和连续未达标的最长帧数 |
| `p50_ms`、`p95_ms`、`p99_ms` | 包延迟分位数 |
| `jitter95_ms`、`ipdv95_ms` | 平滑抖动 P95 及相邻到达包的实际收发间隔差绝对值 P95 |
| `frame95_ms` | 从计划发帧到收齐分片的耗时 P95，只计完整帧 |
| `hash` | 同码率、同方向合成媒体的摘要 |
| `nacks`、`rtx_first` | 反馈中请求重传的序号数和首次有效到达来自 RTX 的包数 |

## 独立数据报和空闲

`udp.csv` 包含本次正式 Linux 和 macOS 回显测试。`preliminary.csv` 单独记录早期版本及诊断实验。空字段表示该轮没有采集对应指标。

`previous/` 保留修复 HTTP/3 连接复用问题前的另一轮开发预览数据。该目录下的通话、独立 UDP 和空闲测试与当前文件使用相同字段，客户端构建不同。报告和脚本均分开统计。

- `sent`、`received`、`lost`、`late` 和 `bytes` 分别为发出、收到回显、没有回显、迟到的回显和成功回显的应用字节数。
- `rtt50_ms`、`rtt95_ms` 和 `jitter95_ms` 统计往返。Linux 另有上行的 `up50`、`up95`、`up_jitter95`、`up_lost` 和 `up_late`。抖动只取连续成功序号间的延迟差绝对值，独立于 WebRTC 的平滑抖动。
- `setup_bytes` 是首次收发和预热阶段的链路字节，`tx`、`rx` 为后续上行和下行字节。
- `idle.csv` 记录独立空闲观察，在指定秒数读取各模式累计的双向 IP 包数和字节数。

## 持续转发与证书到期

- `endurance.csv` 按路径记录持续发送秒数、收到的首尾序号及回显计数。`handshake_gap_s` 取两个时点读取的内核 WireGuard 最新握手时间之差。HTTP/3 无此字段。两种隐私模式额外记录网关停服时的发送、送达和非预期出口计数，以及重启后的新请求结果。
- `recovery.csv` 保留修复前后的停服与恢复结果。`before` 是修复前的客户端，`delivery` 与 `endurance.csv` 的两种隐私模式对应。两份表中的同一次实验只统计一次。
- `expiry.csv` 按到期证书、模式、方向分组。`before` 和 `after` 按应用实际开始发送的时刻区分，`received_pre` 和 `received_post` 分别统计这两组的成功送达数。`drain` 是前一组中在到期时刻或更晚才收到的子集。
