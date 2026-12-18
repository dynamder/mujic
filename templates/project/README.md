# __PACKAGE_NAME__

由 `mujic new` 创建的音乐工程。

## 布局

```text
Mujic.toml             包名、版本、依赖
src/main.scm           入口：定义 (main)，返回一个 session 值
src/lib.scm            可复用的作品定义，供 tests、examples 和其他工程引用
src/motifs.scm         符号动机（Pattern：音符 + 时值，可并发、可重叠）
src/tracks/            MIDI / 音频轨道：clip 列表、音源、效果链、路由
src/instruments/       乐器模块：返回 SoundFont 等音源描述
src/plan.scm           总线、主总线效果与 session 组装
src/fx/                预留：工程内自定义效果函数
assets/soundfonts/     SoundFont (.sf2) 资产
assets/samples/        预留：WAV 采样素材
tests/                 预留：事件、音频指标检查
examples/              预留：同一素材的其他编排
target/                构建产物（已加入 .gitignore）
```

## 命令

```text
mujic check    只求值并校验作品，不写音频
mujic build    离线渲染到 target/__PACKAGE_NAME__.wav
mujic play     构建后用系统播放器打开 WAV
mujic analyze  分析 WAV 文件（或对比多个文件）的电平/动态/立体声/频谱
```

## 约定

- **Pattern**（`src/motifs.scm`）：类似 MIDI 的符号层，单位是**拍**（`1/4`、`3/2` 等精确有理数）。
  音名是 prelude 绑定的 voice：`(e4 1/2)` 表示 E4 持续半拍，`(e4 1/2 100)` 可带力度（默认 90）；
  和弦写成 `((chord c4 e4 g4) 2)`，休止是 `(silence 1/2)`。用 `(phrase (bar ...) (bar ...))`
  按小节书写，每个 `bar` 会按每小节拍数校验（默认 4；`(phrase-in 3 ...)` 用于 3/4）。
  同一时刻的 note 可以并发，时值互相独立；Pattern 不绑定乐器。
- **MIDI Clip（拍 / 小节）**：`(midi-clip at length pattern)` 的 `at`、`length` 都是拍，可用
  `(bars n)`（4/4 下 n 小节 = 4n 拍）或 `(bars n beats-per-bar)` 书写。clip 覆盖 `[at, at+length)`：
  起点在 clip 之外的音符被丢弃，跨过 clip 结尾的音符在结尾被截断（release 尾音仍可继续）。
- **Audio Clip（秒）**：`(audio-clip at-seconds length-seconds path offset-seconds [gain])`
  的所有时间参数都是**实际秒数**，与 session tempo 无关；播放 WAV 素材从 `offset-seconds` 开始的一段，
  不做时间拉伸。音频轨上的 clip 同样按时间线性排列、不能重叠。
- **Track**：`midi-track` 通过 SoundFont 把 MIDI clip 渲染为音频；`audio-track` 直接播放
  WAV clip。轨道有插入效果链、增益、声像，并挂到某个 bus 上。
- **Bus / Master**：`(bus name parent fx gain pan)` 定义总线，轨道默认可直接挂到 `'master`；
  主总线效果写在 `(session tempo master-fx buses tracks)` 里。每个 clip 列表按时间线性排列，
  同一轨道上的 clip 不能重叠。
- **效果是函数**：音频效果构造器（`audio-delay`、`audio-reverb`、`audio-lowpass`、`audio-highpass`、
  `audio-bell`、`audio-low-shelf`、`audio-high-shelf`、`audio-saturate`、`audio-chorus`、`audio-gain`、`audio-limiter`）
  返回 `Fx -> Fx`，用 `(pipe (fx) ...)` 串行组合；`(fx)` 是空链，`fx-chain` 是简写。串行用 `pipe`，
  并行/空间路由用 `bus`，干湿比由节点参数控制。Pattern 效果（`echo`、`transpose`、`velocity-ramp`、`repeat`）
  同样是函数（`Pattern -> Pattern`），用 `(pipe pattern ...)` 组合。
- 资产路径（SoundFont、WAV）相对工程根目录解析。
- 乐谱里一切皆值；只有 `mujic build` 会写文件。
