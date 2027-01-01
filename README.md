# DualDrive Writer · 双驱写字机

两台 TS5003-10 电机驱动五连杆在 A4 纸面上书写和绘图，HLS3950M 舵机负责抬落笔。

[打开三维运动预览](https://ptsfdtz.github.io/DualDrive-Writer/) · 拖动笔尖、回放书写轨迹，或拆开双滑轮查看抬笔结构。无需连接设备。

## 电流与电机保护

**两台电机和抬笔舵机各自在内部执行限流、过流和过温等保护。上位机不额外限流，也不改写设备的保护参数。**

电流、转矩电流（Iq）、电压和温度读数仅供显示和记录。设备报告故障、串口通信异常或运动跟随异常时，上位机会中止任务并尝试停机。

## 在 Windows 上运行

安装 Rust（MSVC）、Visual Studio C++ 构建工具和 Windows SDK 后，从仓库根目录启动工作台。

```powershell
Set-Location desktop
cargo run --locked --release
```

1. **离线编辑**　输入文字、手绘，或导入 Word、Excel、TXT、SVG 和图片。可保存为 DDW 工程，或导出当前页 SVG。
2. **连接设备**　程序通过 COM5 连接左右电机（RS-485，ID 1、2，1 Mbps）和舵机（TTL，ID 3，115200 bps）。连接时以双轴当前姿态为纸面中心，不自动寻零。
3. **执行当前页**　点击「连接并书写」或「连接并绘制」即开始运动。空格暂停或继续，Esc 停止。

在 [machine.toml](desktop/machine.toml) 中设置双轴方向和抬落笔位置，重新连接后生效。当前 `pen_down = 2886`、`pen_up = 2934` 是空载台架值，装笔后按实际行程标定。

## V7 机械文件

[整机模型](models/DualDrive-Writer.FCStd) · [底板孔位](models/B01-360x450-mm.dxf) · [打印件](models/print/) · [肘关节车件](models/turning/)

<details>
<summary>打印、备料与试配</summary>

- 底板 360 × 450 × 12 mm。DXF 按 1∶1 使用，12 个 Ø7.6 mm 盲孔从电机侧加工，深 5 mm。
- 打印盘 01～03 各打一次，共 18 件。用[试配件](models/print/fit/)核对肘关节和孔径，单件补打可用 [STL](models/print/stl/)。
- 轴承用 F688ZZ × 4、F6704ZZ × 2、683ZZ × 4，导套用 JSM-1214-10 × 2。左右肘轴直径均为 8 mm，头下长度分别为 42 和 52 mm。
- 金属车件 J01～J04 各 1 件，J05 共 2 件。中隔套 J03、J04 按装好后的轴承总高减去两只轴承宽度配长，名义长度分别为 11.2 和 10.2 mm。J05 压住内圈，避开轴端。

</details>

汉字笔画数据来自 [Make Me a Hanzi](https://github.com/skishore/makemeahanzi)，见[字库许可](import/hanzi/COPYING)。
