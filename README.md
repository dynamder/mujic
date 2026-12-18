# mujic

一个 Cargo 形状的、用 Scheme 写歌的音乐工程工具原型：**乐谱是值，效果是函数，DAW 结构是 `Session → Bus → Track → Clip`，Rust 引擎负责所有音频原语与离线渲染。**

> 当前状态：第二版原型。音乐工程仍完全用 Scheme 编写，布局类似 Cargo 包；音频处理已改为成熟依赖（SoundFont、fundsp、hound、rubato、rustfft、symphonia），不再手写合成器/WAV 编解码。

## 快速开始

```bash
cargo build --release

./target/release/mujic new examples/nocturne-no-1
./target/release/mujic check examples/nocturne-no-1
./target/release/mujic build examples/nocturne-no-1
./target/release/mujic play  examples/nocturne-no-1
```

仓库里已生成并渲染一份模板示例：`examples/nocturne-no-1/target/nocturne-no-1.wav`（24 拍 / 15 秒的编排，约 17.8 秒成品；48 kHz / 16-bit 立体声；峰值约 -6.9 dBFS）。

另有一份实际钢琴曲示例：`examples/servant-of-the-lake/`（Victor Butzelaar《Servant of the Lake》，poulethope 制谱；21 小节、4/4、♩=90，共 84 拍 / 56 秒，267 个音符事件）。它按 `motifs.scm`（短动机）→ `sections.scm`（A1/A2/A3/B/C 段落）→ `score.scm`（左右手总谱）→ `tracks/piano.scm`（左右手两条轨道、音源与路由）组织，效果函数放在 `src/fx/`（`muted-piano`、`room`、`master-glue`），已渲染为 `examples/servant-of-the-lake/target/servant-of-the-lake.wav`（约 60.8 秒含混响尾音，48 kHz / 16-bit 立体声）。工程内 `reference/` 可放置本地参考录音（已加入 `.gitignore`，不随仓库分发）和参考谱扫描；用 `mujic align` 做 chroma 互相关后，可定位到节选约从参考 2.11 秒开始、速度比例约 1.256（参考实际演奏约 ♩=71.7），并据此校准效果链。

## 核心模型：一个小型离线 DAW

```text
Session { tempo, master_fx, buses, tracks }
│
├── Bus { name, parent, fx, gain, pan }        # 可嵌套，父总线最终是隐式 master
│     └── 总线插入效果链（fundsp）→ 增益/声像 → 父总线
│
├── Track { name, kind, clip-list, bus, fx, gain, pan }
│     ├── MIDI track:  SoundFont 音源 + MidiClip 列表
│     │     MidiClip { at_beats, length_beats, pattern }   # 拍/小节；音符可并发、可重叠
│     │     MIDI clips ──rustysynth──▶ 音频
│     └── Audio track: AudioClip 列表
│           AudioClip { at_seconds, length_seconds, wav路径, offset_seconds, gain }  # 实际秒
│           WAV ──hound 解码 + rubato 重采样──▶ 音频
│     └── 轨道插入效果链（fundsp）→ 增益/声像 → bus
│
└── Master（隐式）: 汇总所有挂到 master 的轨道/总线 → master_fx → WAV（hound）

Session 总时长 = max(MIDI 拍数按 tempo 换算成秒, audio clip 结束秒数)
```

- **时间轴分工**：MIDI 用**拍/小节**（Pattern 起点/时值、MIDI clip 的 `at`/`length`、`bars` helper）；audio 用**实际秒**（`at_seconds`、`length_seconds`、`offset_seconds`），与 session tempo 无关。两种轨道在混音时按秒对齐。
- **Pattern（MIDI 符号层）**：音符有起点、时值（精确有理数拍）、音高、力度；同一时刻可以有多个音符并发（`par`、`(chord ...)` 和弦），时值互相独立，可以重叠。Pattern 不绑定乐器，也不绑定轨道。
- **纯 Lisp 记谱**：音名是 prelude 绑定的 Scheme voice，调用音名就得到一个 Pattern；音符和时值直接并排成 S-expression：

```scheme
(define theme
  (phrase
    (bar (e4 1/2) (a4 1/2) (c5 1) (b4 1/2) (a4 1/2) (e4 1))
    (bar (f4 1/2) (a4 1/2) (c5 1) (b4 1/2) (a4 1/2) (f4 1))
    (bar (e4 1/2) (g4 1/2) (c5 1) (b4 1/2) (g4 1/2) (e4 1))
    (bar (d4 1/2) (g4 1/2) (b4 1) (a4 1/2) (g4 1/2) (d4 1))))
```

  - `(e4 1/2)` = E4 持续半拍；`(e4 1/2 100)` 的第三个数是力度（默认 90）；音名覆盖 MIDI 0..=127，升号用 `s`（`fs4`、`cs4`），降号别名用 `b`（`bb2`、`db4`），也可用低层 `(note 'e4 1/2 [vel])` 或 MIDI 数字。
  - 和弦本身也是 voice：`((chord c4 e4 g4) 2)` 是三个音同时起奏、各持续 2 拍；`(silence 1/2)` 是休止（Steel 内建 `rest` 是列表取尾函数，故乐谱休止叫 `silence`）。
  - `bar` 把小节内的事件分组，`phrase` 顺序连接并校验每个 `(bar ...)` 恰好等于每小节拍数（默认 4；`(phrase-in 3 ...)` 用于 3/4）。不包在 `bar` 里的普通 Pattern 只顺序连接，不做小节校验。
  - 需要独立多声部或重叠音符时，用 `(par ...)` 叠放 Pattern（例如右手旋律与左手分解和弦各写一个声部再 `par`），再用 `(pipe pattern (transpose 12))` 等函数组合。
  - 力度塑形：`(pipe phrase (velocity-ramp 55 100))` 把乐句从 55 渐变到 100；单音重音直接写第三参，如 `(e4 1/2 110)`。
- **MIDI Clip（拍 / 小节）**：`(midi-clip at length pattern)` 的 `at`、`length` 是拍；用 `(bars n)` 写小节（默认 4/4，1 小节 = 4 拍），`(bars n beats-per-bar)` 可指定每小节拍数。clip 覆盖 `[at, at+length)`：
  - 起点在 `[0, length)` 内的音符发声；起点在 clip 之外的音符被丢弃。
  - 跨过 clip 结尾的音符在结尾被强制 note-off（gate 截断），但音源的 release 尾音会继续响。
  - 轨道上的 clip 是一个**线性列表**：按时间排列，允许空隙，不允许同一轨道上的 clip 重叠。
  - `check` 会报告每条轨道被截断（trimmed）和丢弃（dropped）的音符数量。
- **SoundFont 渲染**：MIDI 轨道用 `rustysynth` 离线合成。每个音符按采样位置调度 note-on / note-off；同一音高有重叠音符时会自动分散到多个 MIDI channel，避免后一个音符的 note-off 提前掐掉前一个。音源在 Scheme 里是普通模块，例如：

```scheme
;; src/instruments/soft_piano.scm
(provide soft-piano)
(define (soft-piano)
  (soundfont "assets/soundfonts/florestan-subset.sf2" 0 2 2.0))
;; (soundfont 路径 bank program gain)
```

- **Audio 轨道（秒）**：`(audio-clip at-seconds length-seconds "assets/samples/loop.wav" offset-seconds [gain])` 的所有时间参数都是实际秒数；例如 `(audio-clip 0.0 8.0 "assets/samples/drums.wav" 0.0 0.9)`。素材由 `hound` 解码为单声道/立体声，采样率不同时由 `rubato` 的 FFT 重采样器转换到工程采样率（48 kHz）。不做时间拉伸/warp，也不随 tempo 移动。
- **效果器（“shader”层）是函数，用 `pipe` 组合**：音频效果不是塞进列表的描述符，而是 `Fx -> Fx` 的普通函数；`Fx` 是一条有序的音频节点链，`(fx)` 是空链，`fx-chain` 等价于从空链开始 `pipe`。这和 Pattern 世界的 `Pattern -> Pattern` 完全同构：

```scheme
;; 一个可复用的音色模块（src/fx/muted_piano.scm）：效果函数 Fx -> Fx
(define (muted-piano chain)
  (pipe chain
        (audio-highpass 40.0 0.7)
        (audio-low-shelf 150.0 0.7 0.5)
        (audio-bell 2800.0 0.9 1.5)
        (audio-high-shelf 4200.0 0.7 4.0)
        (audio-saturate 2.0 0.28)
        (audio-chorus 0.22 0.004 0.16)))

;; 参数化模块：返回一个效果函数
(define (room wet)
  (lambda (chain)
    (pipe chain (audio-reverb 18.0 2.4 0.55 wet))))

;; 组合：串行效果 = pipe；并行/发送 = bus 路由；干湿比 = 节点参数
(pipe (fx) muted-piano)             ; 轨道插入链
(pipe (fx) (room 0.30))             ; 总线空间链
(pipe (fx) master-glue)             ; 主总线链
```

  - 可用音频节点（全部基于 `fundsp`，均为立体声 2-in/2-out block 处理）：
    - `(audio-delay time feedback mix)`：反馈延迟（`feedback` + `delay`）
    - `(audio-reverb room-size decay damping mix)`：32 通道 FDN 混响（`reverb_stereo`）
    - `(audio-lowpass cutoff q)` / `(audio-highpass cutoff q)`：状态变量滤波器
    - `(audio-bell frequency q gain-db)` / `(audio-low-shelf frequency q gain-db)` / `(audio-high-shelf frequency q gain-db)`：钟形/低架/高架 EQ（dB 会换算成幅度增益）
    - `(audio-saturate drive mix)`：`tanh` 软饱和（干湿混合）
    - `(audio-chorus rate depth mix)`：双 LFO seed 的立体声合唱（把单声道音源展开一点宽度）
    - `(audio-gain gain-db)`：线性增益（dB）
    - `(audio-limiter attack release)`：立体声 look-ahead 限幅（秒）
  - 效果链可挂在 track、bus、master 上；每一级都做尾音长度估算，混音缓冲预留足够空间，最后裁掉超出 session 长度且低于 -80 dB 的纯静音尾部。
  - 符号效果同样是 `Pattern -> Pattern` 的普通函数：`transpose`、`stretch`、`velocity-ramp`、`echo`、`repeat`，以及 `pipe` 组合。
  - 组合规律：**串行**用 `pipe`（函数组合）；**并行/空间路由**用 `bus`（不同轨道可挂到同一 bus 或不同 bus）；**干湿比**由效果节点参数控制。没有隐藏的“效果器机架”对象，一个 rack 就是一个命名的 `Fx -> Fx` 函数。

## 音乐工程布局（Cargo 形状）

```text
nocturne-no-1/
├── Mujic.toml
├── src/
│   ├── main.scm                 # (main) 返回 session 值
│   ├── lib.scm                  # provide：可复用的 pattern / track / session
│   ├── motifs.scm               # Pattern：主题与低音线
│   ├── tracks/
│   │   ├── lead.scm             # midi-track：clip 列表 + 音源 + 插入效果 + bus
│   │   └── bass.scm
│   ├── instruments/
│   │   ├── soft_piano.scm       # SoundFont 音源模块
│   │   └── synth_bass.scm
│   ├── plan.scm                 # bus、master_fx、session 组装
│   └── fx/.gitkeep              # 预留：工程内自定义效果函数
├── assets/
│   ├── soundfonts/
│   │   ├── florestan-subset.sf2 # 演示用 SoundFont（17 个 GM 音色，约 0.5 MB）
│   │   └── NOTICE.md
│   └── samples/.gitkeep         # 预留：WAV 音频素材
├── tests/.gitkeep
├── examples/.gitkeep
├── target/                      # 构建产物（.gitignore 忽略）
└── README.md
```

固定约定：`Mujic.toml`、`src/main.scm`、可选 `src/lib.scm`、`assets/`、`target/`。`src/` 内模块用 `(provide ...)` / `(require "...")` 连接，`require` 路径相对当前文件（如 `tracks/lead.scm` 里引用 `"../motifs.scm"` 和 `"../instruments/soft_piano.scm"`）。SoundFont/WAV 资产路径相对工程根目录解析。

### 示例：一条 MIDI 轨道

```scheme
(provide lead-track)
(require "../motifs.scm" "../instruments/soft_piano.scm")

(define lead-clips
  (list
    (midi-clip 0 (bars 4) theme)                        ; 第 1~4 小节（4/4 下 16 拍）
    (midi-clip (bars 4) (bars 2)                        ; 第 5~6 小节，高八度再现前两小节
                (pipe theme (transpose 12)))))

(define lead-track
  (midi-track 'lead
              (soft-piano)
              lead-clips
              'music-bus
              (pipe (fx) (audio-delay 0.469 0.30 0.18)) ; 轨道插入效果链
              1.8                                       ; gain 0..2
              0.08))                                    ; pan -1..1
```

### 示例：总线、主总线与 session

```scheme
(define music-bus
  (bus 'music-bus 'master
       (pipe (fx) (audio-reverb 16.0 1.8 0.5 0.16))
       0.95 0.0))

(define song-session
  (session 96
           (pipe (fx) (audio-highpass 25.0 0.7))        ; master fx 链
           (list music-bus)
           (list lead-track bass-track)))

;; src/main.scm
(require "lib.scm")
(define (main) song-session)
```

Scheme 里没有文件名、没有输出路径、没有采样循环：`check` / `build` / `play` 负责求值、校验、渲染与 IO。

## Scheme 原语一览

Rust 侧注册的原语（`src/primitives.rs`）全部以 `%` 开头；`src/prelude.scm` 只做薄封装和函数式糖。

| 类别 | 公开形式 | 说明 |
| --- | --- | --- |
| Pattern | `(phrase (bar (e4 1/2) ...) ...)`、`(phrase-in 3 ...)`、音名 voice `(c4 dur [vel])`、`((chord c4 e4 g4) dur [vel])`、`(note pitch dur [vel])`、`(silence dur)`、`(seq ...)`、`(par ...)` | 单位是拍；每个 `bar` 校验小节长度（默认 4 拍）；音高可用 `c4`、`fs4`、`bb2` 或 0..127；`chord` 返回一个 voice |
| Pattern 效果 | `(transpose semitones)`、`(stretch factor)`、`(velocity-ramp from to)`、`(echo delay decay times)`、`(repeat n)` | 都返回 `Pattern -> Pattern`；用 `(pipe pattern ...)` 串联；`velocity-ramp` 按音符起点从第一个音到最后一个音线性塑造力度（可做渐强/渐弱） |
| MIDI Clip | `(midi-clip at-beats length-beats pattern)`、`(bars n [beats-per-bar])` | 位置/长度是拍；`(bars 4)` 在 4/4 下等于 16 拍，`(bars 2 3)` 在 3/4 下等于 6 拍 |
| Audio Clip | `(audio-clip at-seconds length-seconds path offset-seconds [gain])` | 所有时间参数都是**实际秒**，与 tempo 无关 |
| 音源 | `(soundfont path bank program gain)` | 由 `rustysynth` 渲染 |
| 音频效果函数 | `(fx)`、`(fx-chain step ...)`、`(audio-delay t fb mix)`、`(audio-reverb room decay damping mix)`、`(audio-lowpass cut q)`、`(audio-highpass cut q)`、`(audio-bell f q db)`、`(audio-low-shelf f q db)`、`(audio-high-shelf f q db)`、`(audio-saturate drive mix)`、`(audio-chorus rate depth mix)`、`(audio-gain db)`、`(audio-limiter attack release)` | 每个构造器返回 `Fx -> Fx`；`(fx)` 是空链；用 `pipe` 串行组合；`fx-chain` 是 `(pipe (fx) ...)` 的简写；节点由 `fundsp` 构建 |
| 轨道 | `(midi-track name source clips bus fx gain pan)`、`(audio-track name clips bus fx gain pan)` | `fx` 是效果链值（通常 `(pipe (fx) ...)` 或 `(fx-chain ...)`），`bus` 是 `'master` 或总线名 |
| 总线 / 会话 | `(bus name parent fx gain pan)`、`(session tempo master-fx buses tracks)` | `parent` 可为 `'master` 或另一条总线；禁止环 |

## 命令

| 命令 | 行为 |
| --- | --- |
| `mujic new <dir>` | 从内嵌模板创建工程（含演示 SoundFont、示例编排）；目录名即包名 |
| `mujic check [dir]` | 求值、校验并加载资产（SoundFont / WAV），打印 session、bus、track 摘要与警告，不写音频 |
| `mujic build [dir] [--out FILE]` | 离线渲染到 `target/<包名>.wav`（或指定文件） |
| `mujic play [dir]` | 先 build，再用系统默认播放器打开 WAV |
| `mujic analyze <audio...> [--json]` | 分析一个或多个音频文件的电平、动态、立体声宽度、频谱重心/滚降/平坦度与十段频谱；支持 WAV/MP3/M4A/AAC/FLAC/OGG 解码；多个文件时第一个作为 reference 输出 delta 表 |
| `mujic align <reference> <excerpt> [--excerpt-seconds S] [--excerpt-bpm BPM] [--json]` | 用 12 维 chroma 在完整参考录音里搜索节选渲染：报告参考中的起始偏移、速度比例/等效 BPM、相似度，并把对齐后的参考片段与渲染做指标对比 |

`[dir]` 默认 `.`，并像 Cargo 一样向上查找 `Mujic.toml`。

## 引擎内部结构

```text
src/
├── main.rs / lib.rs / cli.rs   # CLI 与命令编排
├── manifest.rs                 # toml_edit 解析 Mujic.toml
├── templates.rs                # 内嵌工程模板（文本 + SoundFont 二进制）
├── project.rs                  # 工程定位、new、入口求值、输出路径
├── scheme.rs                   # 嵌入 Steel VM，加载 prelude，调用 (main)
├── prelude.scm                 # Scheme 薄封装：pipe、效果构造子、DAW 构造子
├── primitives.rs               # 所有 % 原语与参数校验
├── music.rs                    # Pattern / Clip / Track / Bus / Session / 效果描述符
├── render.rs                   # 校验、调度、总线拓扑、混音、尾音处理、裁尾
├── soundfont.rs                # rustysynth 封装：预设校验、音符调度、channel 分配
├── effects.rs                  # fundsp 封装：延迟/混响/EQ/饱和/合唱/限幅/滤波、增益/声像
├── analyze.rs                  # rustfft 频谱/电平/动态/立体声分析（供 mujic analyze 与参考音频比对）
├── align.rs                    # chroma 互相关：在完整参考录音中定位节选与速度比例（mujic align）
└── audio.rs                    # hound WAV 读写 + rubato FFT 重采样 + symphonia 多格式分析解码
```

关键实现细节：

- **Lisp 记谱**：`prelude.rs` 为 MIDI 0..=127 生成音名绑定（含 `s` 升号、`b` 降号别名），每个音名在 `prelude.scm` 里是接受 `(duration [velocity])` 的 voice；`bar` 只是带 `bar` 标签的 Scheme 列表，`%phrase` 顺序拼接 Pattern，并对每个 `(bar ...)` 校验 span 等于每小节拍数。没有字符串记谱解析器。
- **函数式音频效果链**：Scheme 里 `(audio-reverb ...)` 等构造器返回闭包 `(lambda (chain) (append chain (list effect)))`，`(fx)` 返回空链，`fx-chain` 从空链应用若干效果函数；`pipe` 只负责把 `Fx` 依次传给 `Fx -> Fx`。Rust 侧 track/bus/master 的 `fx` 最终仍解析为 `Vec<AudioEffect>` 并按顺序处理；`render::validate_effects` 对每个节点再做采样率相关校验。
- **分析器**：`analyze.rs` 用 Hann 窗 FFT（4096 点，hop=2048）累计长时功率谱，计算频谱重心、85%/95% rolloff、spectral flatness 与 `<63 Hz … 16k+` 十段能量；时域计算 peak/RMS/crest、400 ms 短时 RMS 的 95%−10% 动态范围、左右相关度、side/mid 与左右平衡。输入用 `symphonia` 解码（WAV 优先走 hound 以保留 bit depth），多种格式共用同一套指标。
- **参考对齐**：`align.rs` 把两段音频映射到 55–2000 Hz 的 12 维归一化 chroma 序列（约 0.3 s 窗、0.1 s hop），先在半帧率上粗搜速度比例 0.5–1.8 与偏移，再全帧率精搜；`mujic align` 用它定位《Servant of the Lake》节选在完整演奏中的位置，并截取参考对应片段做同一套指标比较。
- **并发音符与 clip 截断**：`render::prepare` 把 MIDI clip 内 Pattern 的音符映射到采样帧，计算 gate 起止；AudioClip 则直接把秒数换成采样帧。`soundfont::render_notes` 把每个音符变成 note-on / note-off 事件，按帧推进合成器，在相邻事件之间只渲染必要的采样段。Session 的播出跨度取“MIDI 拍数按 tempo 换算的秒数”和“audio clip 结束秒数”的较大者。
- **总线求和顺序**：`render::bus_processing_order` 对总线图做后序 DFS（子总线先于父总线），并在发现环时报错；每个总线的缓冲独立应用效果、增益/声像，再加到父总线。
- **尾音与裁剪**：每级效果提供保守的 `tail_seconds()`；总渲染长度 = 编排跨度 + 最长路径尾音 + 0.25 s 安全余量。渲染结束后若末尾静音低于阈值，裁到 session 跨度与最后一个可闻采样中的较大者。
- **安全上限**：超过 0.97 峰值时整体归一到 0.97（纯增益保护，不是压缩器）；非有限采样直接报错；单次渲染上限 900 秒。
- **依赖**：`rustysynth 1.3`（SoundFont 离线合成）、`fundsp 0.23`（DSP 节点/效果，关闭了不需要的文件加载特性）、`hound 3.5`（WAV I/O）、`rubato 5.1`（FFT 重采样）、`rustfft 6`（分析用 FFT）、`symphonia 0.5`（MP3/M4A/AAC/FLAC/OGG 分析解码）、`steel-core 0.8.3`（Scheme VM）、`toml_edit`、`clap`、`anyhow`、`num-rational`。`Cargo.lock` 已锁定。

## 验证

```text
cargo test --offline      # 33 个测试全部通过（25 个单元测试 + 8 个 DAW 集成测试）
cargo clippy --offline --all-targets -- -D warnings   # 无警告
```

测试覆盖：Lisp `phrase` 记谱（音名 voice、小节校验、和弦、休止、力度与错误输入）、生成的音名绑定、Pattern 并发/时值/回声/拉伸/力度渐变、音名解析、manifest、WAV 往返、44.1k→48k 重采样、symphonia 回退解码、fundsp 延迟/混响/滤波/EQ/饱和/合唱/增益/限幅与立体声展开、chroma 偏移与速度对齐、SoundFont 渲染与重叠音符（含 clip 截断/丢弃计数）、音频轨道按秒线性拼接、双手复调 + 持续音 + 十六分音符纹理的渲染、总线/主总线效果与尾音、嵌套总线、未知总线/环/轨道名重复/clip 重叠的校验，通过 Scheme `evaluate_source` 构建音频轨道并渲染与函数式效果链，`mujic analyze` 的响度/频谱/立体声/JSON 指标，以及 `examples/servant-of-the-lake` 实际乐曲示例的 84 拍 / 267 音符完整校验（0 丢弃、0 截断）。

## 第三方资产说明

演示工程携带的 `templates/project/assets/soundfonts/florestan-subset.sf2`（17 个 GM 音色）来自 MIT 许可的 [TinySoundFont](https://github.com/schellingb/TinySoundFont) 仓库 `examples/` 目录，文件名指向 Nando Florestan 的 Florestan SoundFont 系列。它被用作开箱即用的开发/演示音色；在把音色库用于正式分发前，请核对 SoundFont 素材本身的授权，或换成你自己的 `.sf2` 并更新 `src/instruments/*.scm`。详见工程内的 `assets/soundfonts/NOTICE.md`。

## 许可证

本项目代码以 [MIT](./LICENSE) 许可证开源，版权归 dynamder 所有。

示例音乐及第三方资产（如 SoundFont）版权归各自权利人所有；参考录音与参考谱扫描文件已通过 `.gitignore` 排除，不随仓库分发。

## 当前边界与下一步

- **VST 尚未接入**：SoundFont 已实现；`SoundSource` 枚举/音源模块接口就是为 VST/CLAP 适配器预留的插槽。目前没有选到成熟、可移植、纯 Rust 的 VST3 宿主 crate（`vst` 仍是旧的 VST2 风格），不想为了“有 VST”而塞一个不成熟的宿主。下一步若要接，建议单独设计 VST/CLAP 后端的加载、状态保存与离线 bounce。
- **MIDI 事件只有音符**：还没有 CC、pitch bend、program change 自动化、每 clip 独立音色；一条 MIDI 轨目前固定一个 SoundFont 预设（bank/program）。
- **速度单一，拍号不进入 session**：整首曲子一个 BPM，没有速度图；`session` 不保存拍号，小节校验由 `phrase` / `phrase-in` 的每小节拍数和 `bars` 的可选参数显式给出（默认 4 拍/小节）。MIDI 位置随 tempo 换算成秒，audio clip 则固定在绝对秒轴上，换 tempo 时二者不会自动按小节重新对齐；audio 不做时间拉伸。
- **Audio clip 仅 WAV**（单声道/立体声、≤32-bit PCM/float）；没有淡入淡出、交叉淡化、loop 模式。分析工具已用 `symphonia` 支持 MP3/M4A/AAC/FLAC/OGG 解码，但 audio clip 播放尚未接入这些格式。
- **音频效果节点已扩展**：延迟、混响、高低通、bell/low-shelf/high-shelf EQ、tanh 软饱和、双 LFO 立体声合唱、look-ahead 限幅；仍没有压缩器、自动化参数、侧链和独立 send 量（可用多总线与增益近似）。效果函数可以任意命名组合，但所有节点仍是离线 block 处理。
- **音色参考已用演奏音频校准**：本地参考录音是完整曲目（不随仓库分发），节选经 `mujic align` 对齐到约 2.11 s 处（速度比例 1.256，约 ♩=71.7）；`servant-of-the-lake` 的效果链据此调到非常暗、低频厚、极宽的“闷钢琴”音色（参考开头节选：peak -10.5 / RMS -25.1 dBFS、corr 0.45、side/mid -4.2 dB、centroid 296 Hz；当前渲染对齐后：peak -11.25 / RMS -25.33 dBFS、corr 0.46、side/mid -4.3 dB、centroid 308 Hz）。剩余差异主要是参考的动态范围更平（5.4 vs 7.8 dB，可能与演奏/环境声有关）以及演示 SoundFont 的合成音色本身。
- **依赖包机制尚未接线**：`Mujic.toml` 的 `[dependencies]` 能解析，但非空会明确报错；本地 path 乐器库/效果库/素材库、`Mujic.lock`、registry 都还没做。
- **`tests/`、`examples/` 只是布局占位**：还没有 `mujic test` 或 `--example`；`src/fx/` 已在 `examples/servant-of-the-lake` 中作为效果模块目录使用，模板工程里仍是预留。
- **离线、单文件输出**：最大 900 秒，48 kHz/16-bit 立体声；没有实时引擎或分轨导出；`mujic play` 依赖系统播放器，未在无声卡环境实测。
- **SoundFont 尾音是保守估计**：`rustysynth` 不暴露最长 release 时间，当前固定预留 3 秒（再叠加效果尾音），因此渲染缓冲通常比实际成品长，末尾由裁尾逻辑处理。

建议的下一步优先级：1) 用 `mujic align`/`mujic analyze` 做逐段（分句/分小节）比对，进一步校准动态与高频细节；2) 接入 VST/CLAP 或更好的钢琴 SoundFont/采样音色，弥合合成音色与原声钢琴的差距；3) `mujic test` + `examples/` 复用验证；4) 本地 `path` 依赖与可复用乐器/效果库包。
