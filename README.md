# mujic

一个 Cargo 形状的、用 Scheme 写歌的音乐工程工具原型：**乐谱是值，效果是函数，DAW 结构是 `Session → Bus → Track → Clip`，Rust 引擎负责所有音频原语与离线渲染。**

> 当前状态：第二版原型。音乐工程仍完全用 Scheme 编写，布局类似 Cargo 包；音频处理已改为成熟依赖（SoundFont、VST3 宿主、fundsp、hound、rubato、rustfft、symphonia），不再手写合成器/WAV 编解码。

## 快速开始

```bash
cargo build --release

./target/release/mujic new examples/nocturne-no-1
./target/release/mujic check examples/nocturne-no-1
./target/release/mujic build examples/nocturne-no-1
./target/release/mujic play  examples/nocturne-no-1
# 局部预览与监听改动（预览写入 target/<包名>.preview.wav）
./target/release/mujic play  examples/nocturne-no-1 --from 2.0 --duration 5.0
./target/release/mujic watch examples/nocturne-no-1 --from 2.0 --duration 5.0
```

仓库里已生成并渲染一份模板示例：`examples/nocturne-no-1/target/nocturne-no-1.wav`（24 拍 / 15 秒的编排，约 17.8 秒成品；48 kHz / 16-bit 立体声；峰值约 -6.9 dBFS）。

另有一份实际钢琴曲示例：`examples/servant-of-the-lake/`（Victor Butzelaar《Servant of the Lake》，poulethope 制谱；21 小节、4/4、♩=90，共 84 拍 / 56 秒，267 个音符事件）。重制后的它按 `motifs.scm`（短动机）→ `sections.scm`（A1/A2/A3/B/C 段落）→ `score.scm`（纯音符左右手总谱）→ `performance.scm`（确定性 `humanize`、CC11 expression 包络、CC64 legato 踏板）→ `automation.scm`（`music-bus` 增益电平骑乘、两轨 lowpass cutoff 呼吸）→ `tracks/piano.scm` + `plan.scm` 组织，效果函数放在 `src/fx/`（`muted-piano`、`room`、`master-glue`），已渲染为 `examples/servant-of-the-lake/target/servant-of-the-lake.wav`（约 61.1 秒含混响尾音，48 kHz / 16-bit 立体声；两轨分别有 384 / 399 个控制事件、34 个参数自动化事件，0 丢弃/截断）。工程内 `reference/` 可放置本地参考录音（已加入 `.gitignore`，不随仓库分发）和参考谱扫描；用 `mujic align` 做 chroma 互相关后，可定位到节选约从参考 2.08 秒开始、速度比例约 1.256（参考实际演奏约 ♩=71.7），chroma 相似度 0.830，并据此校准演奏动态、音色与自动化。详见示例内 README。

## 核心模型：一个小型离线 DAW

```text
Session { tempo, master_fx, buses, tracks, automation }
│
├── Bus { name, parent, fx, gain, pan }        # 可嵌套，父总线最终是隐式 master
│     └── 总线插入效果链（fundsp）→ 增益/声像 → 父总线
│
├── Track { name, kind, clip-list, bus, fx, gain, pan }
│     ├── MIDI track:  SoundFont 或 VST3 音源 + MidiClip 列表
│     │     MidiClip { at_beats, length_beats, pattern }   # 拍/小节；音符/控制事件可并发
│     │     Pattern { events, controls, span }              # 音符 + CC/pitch bend 控制事件
│     │     MIDI clips ──rustysynth / vst3-host──▶ 音频
│     └── Audio track: AudioClip 列表
│           AudioClip { at_seconds, length_seconds, wav路径, offset_seconds, gain }  # 实际秒
│           WAV ──hound 解码 + rubato 重采样──▶ 音频
│     └── 轨道插入效果链（fundsp）→ 增益/声像 → bus
│
└── Master（隐式）: 汇总所有挂到 master 的轨道/总线 → master_fx → WAV（hound）

Session 总时长 = max(MIDI 拍数按 tempo 换算成秒, audio clip 结束秒数)
```

- **时间轴分工**：MIDI 用**拍/小节**（Pattern 起点/时值、MIDI clip 的 `at`/`length`、`bars` helper）；audio 用**实际秒**（`at_seconds`、`length_seconds`、`offset_seconds`），与 session tempo 无关。两种轨道在混音时按秒对齐。
- **Pattern（MIDI 符号层）**：音符有起点、时值（精确有理数拍）、音高、力度；同一时刻可以有多个音符并发（`par`、`(chord ...)` 和弦），时值互相独立，可以重叠。Pattern 还可以带普通列表形式的 **CC / pitch bend 控制事件**；不绑定乐器，也不绑定轨道。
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
  - `check` 会报告每条轨道被截断（trimmed）和丢弃（dropped）的音符数量，以及保留/丢弃的控制事件数量。
- **表达式/控制事件（普通 Scheme 数据）**：CC（含 sustain/踏板、expression、modulation、volume、pan 等）、pitch bend、channel/poly aftertouch 与 VST3 note expression 都是普通列表记录，和音符共享拍时间轴与 Pattern 变换：

```scheme
(pipe phrase
      (controls (sustain 0 #t)              ; CC64=127
                (pitch-bend 1 0.5)          ; 归一化 -1..1，映射到 14-bit
                (expression 2 100)          ; CC11=100
                (sustain 4 #f)              ; CC64=0；`controls` 追加到当前 Pattern
                (channel-aftertouch 1 64)   ; 通道压力 0..127
                (poly-aftertouch 2 'c4 90)  ; 复音后触（音高用引号符号或 MIDI 数字）
                (note-expression 2 'c4 'vibrato 0.7)))  ; VST3 0..1 归一化

;; 或从普通控制列表构造 / 读取：
(pattern-controls p)                   ; => ((cc 0 64 127) (pitch-bend 1 0.5) ...)
(pattern-from-controls (list (cc 0 64 127) (pitch-bend 1 0.5)) 4)
(pattern-with-controls p (list (sustain 0 #t) (sustain 4 #f)))
```

  - 控制记录：`(cc at controller value)`（控制器和值都是 `0..=127` 整数）、`(pitch-bend at amount)`（`-1.0..=1.0`）、`(channel-aftertouch at pressure)`、`(poly-aftertouch at pitch pressure)`、`(note-expression at pitch kind value)`（`kind` 为标准符号 `'volume`/`'pan`/`'tuning`/`'vibrato`/`'expression`/`'brightness` 或自定义 type ID，`value` 归一化 `0..=1`）。`sustain`/`expression`/`modulation`/`channel-volume`/`channel-pan` 是常用 CC 的封装。
  - 事件在 clip 内 `at <= length` 保留（`at == length` 可写小节末尾踏板抬起），`at > length` 丢弃；同帧顺序为 note-off → CC/pitch bend/channel-aftertouch → note-on → poly-aftertouch/note-expression。Poly aftertouch 和 note-expression 的 `pitch` 在 `transpose` 时随音符一起移调；`echo` 仍只复制音符。
  - SF2 渲染会把 CC/pitch bend 和压力事件广播到该轨道实际使用的全部 channel；若踏板到轨道末尾仍按下，会自动补一次 CC64=0 释放。`rustysynth` 目前忽略 channel/poly aftertouch（`check` 会给出警告），且 SoundFont 轨道不能使用 VST3 note-expression（`check` 提前报错）。
  - VST3 渲染通过 `send_midi_event_at` 发送 `ControlChange`/`PitchBend`/`ChannelAftertouch`/`PolyAftertouch`；`note-expression` 用 `send_note_expression_at` 发送到该音高最近起奏且仍在发声的音符（`at` 可与 note-on 同帧），插件必须通过 `INoteExpressionController` 声明该维度。用 `(vst-note-expressions path)` 查询插件支持的维度（记录为 `(type-id kind title short-title unit min max default step-count bipolar one-shot absolute)`）。
  - articulation 不新增核心语法：仍按乐器用普通 keyswitch 音符/CC 表达；支持 aftertouch/note-expression 的 VST3 乐器也可以直接使用相应控制事件。
- **SoundFont 渲染**：MIDI 轨道用 `rustysynth` 离线合成。每个音符按采样位置调度 note-on / note-off；同一音高有重叠音符时会自动分散到多个 MIDI channel，避免后一个音符的 note-off 提前掐掉前一个；CC/pitch bend 控制会广播到这些 channel。音源在 Scheme 里是普通模块，例如：

```scheme
;; src/instruments/soft_piano.scm
(provide soft-piano)
(define (soft-piano)
  (soundfont "assets/soundfonts/florestan-subset.sf2" 0 2 2.0))
;; (soundfont 路径 bank program gain)
```

- **VST3 乐器音源**：用 `(vst path ...)` 声明，插件路径相对工程根目录（也接受绝对路径）。预设引用工程内 `.vstpreset`（标准 VST3 预设）或 `.json`（宿主预设），源码参数覆盖在预设之后应用，值是 VST3 归一化值 `0..1`：
  ```scheme
  (vst "C:/Program Files/Common Files/VST3/Massive.vst3"
       (vst-preset "assets/massive-lead.vstpreset")
       (vst-param "OSC1-WAVETABLE" 0.35)
       (vst-param 57 0.8))                 ; 稳定参数 ID
  ```
  参数枚举用 `(vst-parameters "C:/.../Massive.vst3")`，返回普通列表 `(id name unit min max default step-count automatable)`；自动化目标写成 `(list 'track "lead" 'source 'param "MASTER-VOLUME")` 或 `(list 'track "lead" 'source 'param 57)`。VST3 乐器离线渲染支持音符、CC/pitch bend/pedal MIDI 事件、参数事件、transport、延迟补偿与尾音；音源后端封装在 `src/vst.rs` 与 `src/vst/`（`vst3-host`），不依赖插件 GUI，也不保证插件输出 bit-exact。
- **Audio 轨道（秒）**：`(audio-clip at-seconds length-seconds "assets/samples/loop.wav" offset-seconds [gain])` 的所有时间参数都是实际秒数；例如 `(audio-clip 0.0 8.0 "assets/samples/drums.wav" 0.0 0.9)`。素材由 `hound`（WAV）或 `symphonia`（MP3/M4A/AAC/FLAC/OGG）解码为单声道/立体声，采样率不同时由 `rubato` 的 FFT 重采样器转换到工程采样率（48 kHz）。不做时间拉伸/warp，也不随 tempo 移动。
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
  - **全部内置效果参数都可自动化**：delay、reverb、filter/EQ、gain、saturate、chorus、limiter 的每个参数都可通过 `param-event`/`param-ramp` 控制。自动化路径分别使用逐样本参数更新的 8-line FDN 混响、4-tap 立体声合唱与联动 look-ahead 限幅（静态路径仍可用 `fundsp` 节点）；limiter 的 look-ahead 为自动化 lane 中最大的 attack 时间，超过峰值 1.0 的部分会被限幅到安全范围。
  - 符号效果同样是 `Pattern -> Pattern` 的普通函数：`transpose`、`stretch`、`velocity-ramp`、`echo`、`repeat`，以及 `pipe` 组合；这些变换和 `phrase`/`bar` 小节校验现在都实现在 Scheme 标准库（`src/prelude.scm`）中，核心只保留数据协议与渲染原语。
  - **作曲标准库**（全部是普通 Scheme、纯函数，无隐藏随机状态）：`(rng seed)`/`(rng-next state)`、`(random-float seed index)`、`(random-int seed index bound)`、`(random-choice seed index items)`、`(chance seed index probability)`、`(random-sequence seed count)`；`(euclid hits steps)`/`(euclid-indices ...)`/`(euclid-notes hits steps step-beats pitch [velocity])`；`(scale-pitches root 'major [octaves])`、`(chord-pitches root 'major7)`、`(scale-notes ...)`、`(chord-notes ...)`；`(voice-lead from to [low high])`、`(voice-leading chords [low high])`；`(swing amount [pair-beats])` 与 `(humanize seed timing velocity)`。例如 `(pipe (seq (c4 1/2) (d4 1/2) (e4 1/2) (f4 1/2)) (swing 1/3))` 是典型三连音 swing，`(humanize 42 1/64 8)` 给音符加入确定性的时间/力度微扰。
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

固定约定：`Mujic.toml`、`src/main.scm`、可选 `src/lib.scm`、`assets/`、`target/`。`src/` 内模块用 `(provide ...)` / `(require "...")` 连接，`require` 路径相对当前文件（如 `tracks/lead.scm` 里引用 `"../motifs.scm"` 和 `"../instruments/soft_piano.scm"`）。SoundFont/WAV 资产以及 VST3 插件/预设路径相对工程根目录解析。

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

Rust 侧注册的原语（`src/primitives.rs` 与 `src/primitives/`）全部以 `%` 开头，只覆盖数据协议、校验、I/O 与渲染；`src/prelude.scm` 是普通 Scheme 标准库，实现记谱、Pattern 构造/变换、`phrase` 小节校验、控制事件和 DAW 构造子。

| 类别 | 公开形式 | 说明 |
| --- | --- | --- |
| Pattern | `(phrase (bar (e4 1/2) ...) ...)`、`(phrase-in 3 ...)`、音名 voice `(c4 dur [vel])`、`((chord c4 e4 g4) dur [vel])`、`(note pitch dur [vel])`、`(silence dur)`、`(seq ...)`、`(par ...)` | 单位是拍；每个 `bar` 校验小节长度（默认 4 拍）；音高可用 `c4`、`fs4`、`bb2` 或 0..127；`chord` 返回一个 voice；全部实现在 `prelude.scm` |
| 事件数据 | `(note-event start dur pitch [vel])`、`(pattern-events p)`、`(pattern-controls p)`、`(pattern-span p)`、`(pattern-from-events events [span])`、`(pattern-from-controls controls [span])`、`(pattern-with-controls p controls)` | Pattern 与普通列表 `(start duration pitch velocity)` / `(cc at controller value)` / `(pitch-bend at amount)` 双向转换，可用 `map`/递归/宏任意变换；`span` 需覆盖音符结束与控制时间；设计见 `docs/core-primitives.md` |
| 表达式/控制事件 | `(cc at controller value)`、`(pitch-bend at amount)`、`(channel-aftertouch at pressure)`、`(poly-aftertouch at pitch pressure)`、`(note-expression at pitch kind value)`、`(sustain at down?)`、`(expression at value)`、`(modulation at value)`、`(channel-volume at value)`、`(channel-pan at value)`、`(controls event ...)`、`(vst-note-expressions path)` | 普通列表记录；CC 覆盖踏板/expression/modulation 等全部 MIDI CC，pitch bend 为归一化 `-1..1`，aftertouch 为 `0..=127` 压力，note-expression 为 VST3 归一化 `0..=1`；`controls` 返回 `Pattern -> Pattern` 追加事件；SF2 支持 CC/pitch bend（压力事件会警告忽略），VST3 全部支持 |
| Pattern 效果 | `(transpose semitones)`、`(stretch factor)`、`(velocity-ramp from to)`、`(echo delay decay times)`、`(repeat n)`、`(swing amount [pair-beats])`、`(humanize seed timing velocity)` | 都返回 `Pattern -> Pattern`；用 `(pipe pattern ...)` 串联；`velocity-ramp` 按音符起点从第一个音到最后一个音线性塑造力度；`stretch`/`repeat`/`swing`/`humanize` 等按语义作用于控制事件；`transpose` 会同步移调 poly-aftertouch/note-expression 的音高；`echo` 复制音符 |
| 随机 / 概率 | `(rng seed)`、`(rng-next state)`、`(random-float seed index)`、`(random-int seed index bound)`、`(random-choice seed index items)`、`(chance seed index probability)`、`(probability ...)`、`(random-sequence seed count)` | 纯函数式 32-bit LCG/xorshift 风格确定性随机；种子/状态显式传入，同一输入总是得到同一结果；`rng-next` 返回 `(list value next-state)`，`random-float` 在 `[0,1)` |
| Euclid / 音阶 / 和弦 | `(euclid hits steps)`、`(euclid-indices hits steps)`、`(euclid-notes hits steps step-beats pitch [velocity])`、`(scale-pitches root scale [octaves])`、`(chord-pitches root quality)`、`(scale-notes root scale step-beats [velocity])`、`(chord-notes root quality duration [velocity])`、`(pitch-number pitch)` | `euclid` 返回 Bjorklund 分布的布尔列表（从第一个 onset 开始），`euclid-notes` 直接生成 Pattern；scale/chord 表覆盖 major/minor/modes/pentatonic/blues/chromatic 与常见三/七/九和弦；根音可用 MIDI 数字或引号音名（如 `'c4`） |
| 声部进行 | `(voice-lead from to [low high])`、`(voice-leading chords [low high])` | 把目标和弦放到最小移动的八度位置（默认范围 48..84）；输出普通 MIDI 音高列表，可直接用于 Pattern 或 `chord-notes` |
| MIDI Clip | `(midi-clip at-beats length-beats pattern)`、`(bars n [beats-per-bar])` | 位置/长度是拍；`(bars 4)` 在 4/4 下等于 16 拍，`(bars 2 3)` 在 3/4 下等于 6 拍 |
| Audio Clip | `(audio-clip at-seconds length-seconds path offset-seconds [gain])` | 所有时间参数都是**实际秒**，与 tempo 无关 |
| 音源 | `(soundfont path bank program gain)`、`(vst path (vst-preset path) (vst-param id-or-name value) ...)`、`(vst-parameters path)`、`(vst-note-expressions path)` | SoundFont 由 `rustysynth` 渲染；VST3 乐器由 `vst3-host` 离线渲染（默认进程隔离）。两者都支持音符与 CC/pitch bend 控制事件；VST3 还支持 channel/poly aftertouch 与 per-note expression。VST 参数值归一化 `0..1`，按稳定 ID 或唯一名字寻址；`vst-parameters` 返回 `(id name unit min max default step-count automatable)`，`vst-note-expressions` 返回支持的 note-expression 维度 |
| 音频效果函数 | `(fx)`、`(fx-chain step ...)`、`(audio-delay t fb mix)`、`(audio-reverb room decay damping mix)`、`(audio-lowpass cut q)`、`(audio-highpass cut q)`、`(audio-bell f q db)`、`(audio-low-shelf f q db)`、`(audio-high-shelf f q db)`、`(audio-saturate drive mix)`、`(audio-chorus rate depth mix)`、`(audio-gain db)`、`(audio-limiter attack release)` | 每个构造器返回 `Fx -> Fx`；`(fx)` 是空链；用 `pipe` 串行组合；`fx-chain` 是 `(pipe (fx) ...)` 的简写；节点由 `fundsp` 构建 |
| 轨道 | `(midi-track name source clips bus fx gain pan)`、`(audio-track name clips bus fx gain pan)` | `fx` 是效果链值（通常 `(pipe (fx) ...)` 或 `(fx-chain ...)`），`bus` 是 `'master` 或总线名 |
| 总线 / 会话 | `(bus name parent fx gain pan)`、`(session tempo master-fx buses tracks [automation])` | `parent` 可为 `'master` 或另一条总线；禁止环；`automation` 为参数事件列表 |
| 参数自动化 | `(param-event at target value)`、`(param-ramp start end target from to)` | 目标是普通列表：track/bus 的 `'gain`/`'pan`，内置效果节点 `(list 'track "lead" 'fx 0 'cutoff)`、`(list 'bus "music-bus" 'fx 0 'gain-db)`、`(list 'master 'fx 0 'gain-db)`（**所有内置效果参数**，含 reverb/chorus/limiter），VST 音源参数 `(list 'track "lead" 'source 'param "Cutoff")` 或 `(list 'track "lead" 'source 'param 3)`；事件按拍定位，由引擎应用/平滑；具体参数名见 `docs/core-primitives.md` |

## 命令

| 命令 | 行为 |
| --- | --- |
| `mujic new <dir>` | 从内嵌模板创建工程（含演示 SoundFont、示例编排）；目录名即包名 |
| `mujic check [dir]` | 求值、校验并加载资产（SoundFont / WAV / VST3 插件与预设），打印 session、bus、track 摘要与警告，不写音频 |
| `mujic build [dir] [--out FILE] [--from S] [--duration S]` | 离线渲染到 `target/<包名>.wav`（或指定文件）；`--from/--duration` 输出局部窗口（从开头处理以保证效果状态准确，只保留请求片段） |
| `mujic play [dir] [--from S] [--duration S]` | 不带区间时先 build 再打开；带区间时渲染 `target/<包名>.preview.wav` 并播放 |
| `mujic watch [dir] [--from S] [--duration S] [--interval-ms MS] [--once]` | 监听源码/资产元数据变化并重渲染；错误不会退出监听，修复后继续；`--once` 只渲染一次后退出 |
| `mujic analyze <audio...> [--json]` | 分析一个或多个音频文件的电平、动态、立体声宽度、频谱重心/滚降/平坦度与十段频谱；支持 WAV/MP3/M4A/AAC/FLAC/OGG 解码；多个文件时第一个作为 reference 输出 delta 表 |
| `mujic align <reference> <excerpt> [--excerpt-seconds S] [--excerpt-bpm BPM] [--json]` | 用 12 维 chroma 在完整参考录音里搜索节选渲染：报告参考中的起始偏移、速度比例/等效 BPM、相似度，并把对齐后的参考片段与渲染做指标对比 |

`[dir]` 默认 `.`，并像 Cargo 一样向上查找 `Mujic.toml`。

## 引擎内部结构

```text
src/
├── main.rs / lib.rs / cli.rs   # 二进制入口与 CLI（clap 定义、分发）
├── cli/                        # commands（new/check/build/play/watch）、analyze（analyze/align）、report（输出格式化/播放器）
├── manifest.rs                 # toml_edit 解析 Mujic.toml
├── templates.rs                # 内嵌工程模板（文本 + SoundFont 二进制）
├── project.rs                  # 工程定位、new、入口求值、输出路径
├── scheme.rs                   # 嵌入 Steel VM，加载 prelude，调用 (main)
├── prelude.scm                 # Scheme 标准库：记谱、Pattern 变换、phrase、控制事件、DAW 构造子
├── primitives.rs               # % 原语注册根
├── primitives/                 # 按领域拆分：convert/event/pattern/clip/source/effect/routing/automation
├── music.rs                    # Pattern / Clip / Track / Bus / Session / 控制事件 / 效果描述符
├── source.rs                   # 源位置 provenance：解析 Steel span、解析为 path:line:column、格式化
├── render.rs                   # 公开渲染 API、摘要/报告类型与 WAV 输出
├── render/                     # prepare（校验/资产/时间线/自动化装配）、validate、automation、mix（混音/归一化/裁尾）、util
├── soundfont.rs                # rustysynth 封装：预设校验、音符/CC/pitch bend 调度、channel 分配
├── vst.rs                      # VST3 公开门面：VstInstrument、元数据类型与常量
├── vst/                        # host（加载/进程隔离/预设/参数）、render（离线 block 调度）、params、expressions
├── effects.rs                  # 效果链调度：静态 fundsp 构建、自动化分发、参数上下文与 strip 增益/声像
├── effects/                    # 每个效果一个模块，静态构建与自动化动态 DSP 同处一文件
│   ├── delay.rs / reverb.rs / chorus.rs / limiter.rs
│   └── filter.rs / eq.rs / gain.rs / saturate.rs
├── watch.rs                    # watch 模式的项目文件元数据快照与 diff
├── analyze.rs                  # rustfft 频谱/电平/动态/立体声分析（供 mujic analyze 与参考音频比对）
├── align.rs                    # chroma 互相关：在完整参考录音中定位节选与速度比例（mujic align）
├── audio.rs                    # hound WAV 读写 + rubato FFT 重采样 + symphonia 多格式分析解码
└── bin/vst3-host-helper.rs     # VST3 进程隔离 helper（无 GUI，复用 vst3-host 协议）
```

关键实现细节：

- **Lisp 记谱**：`prelude.rs` 为 MIDI 0..=127 生成音名绑定（含 `s` 升号、`b` 降号别名），每个音名在 `prelude.scm` 里是接受 `(duration [velocity])` 的 voice；`bar` 只是带 `bar` 标签的 Scheme 列表，`phrase`/`phrase-in` 在 Scheme 标准库中顺序拼接 Pattern 并校验每个 `(bar ...)` 的 span。没有字符串记谱解析器。
- **标准库与核心边界**：`note`、`silence`、`chord`、`seq`/`par`、`transpose`/`stretch`/`velocity-ramp`/`echo`/`repeat`、`phrase`、`controls` 等都通过 `pattern-events`/`pattern-controls`/`pattern-span` 操作普通列表并调用 `%make-pattern` 重建；Rust 核心不再包含这些音乐变换实现。
- **源位置 provenance**：公开构造器是 `defmacro`，宏展开时用 `syntax-span` 捕获调用点并作为可选 `SourceLocation` 存入值；`scheme.rs` 调用 `source::resolve_session_sources` 将其解析成文件/行/列。Steel 0.8.3 的宏参数有理数字面量会触发转换错误，因此 `sanitize-args` 在展开期把 `1/2` 改写为 `(/ 1 2)` 并保留 span。`render/prepare.rs` 的准备阶段校验错误附带 `(at src/...:line:col)`，资产/插件/预设错误同时给出相对路径、解析后的绝对路径与工程根目录。
- **函数式音频效果链**：Scheme 里 `(audio-reverb ...)` 等构造器返回闭包 `(lambda (chain) (append chain (list effect)))`，`(fx)` 返回空链，`fx-chain` 从空链应用若干效果函数；`pipe` 只负责把 `Fx` 依次传给 `Fx -> Fx`。Rust 侧 track/bus/master 的 `fx` 最终仍解析为 `Vec<AudioEffect>` 并按顺序处理；每个效果的参数名/范围/可自动化标志只在 `music.rs::EffectParameterSpec` 定义一次，Scheme 构造与 `render/validate.rs` 的 `validate_effects` 都走同一套校验，采样率相关的 Nyquist 限制由 `validate_effects` 追加检查。
- **分析器**：`analyze.rs` 用 Hann 窗 FFT（4096 点，hop=2048）累计长时功率谱，计算频谱重心、85%/95% rolloff、spectral flatness 与 `<63 Hz … 16k+` 十段能量；时域计算 peak/RMS/crest、400 ms 短时 RMS 的 95%−10% 动态范围、左右相关度、side/mid 与左右平衡。输入用 `symphonia` 解码（WAV 优先走 hound 以保留 bit depth），多种格式共用同一套指标。
- **参考对齐**：`align.rs` 把两段音频映射到 55–2000 Hz 的 12 维归一化 chroma 序列（约 0.3 s 窗、0.1 s hop），先在半帧率上粗搜速度比例 0.5–1.8 与偏移，再全帧率精搜；`mujic align` 用它定位《Servant of the Lake》节选在完整演奏中的位置，并截取参考对应片段做同一套指标比较。
- **并发音符、控制事件与 clip 截断**：`render/prepare.rs` 把 MIDI clip 内 Pattern 的音符与控制事件映射到采样帧，计算 gate 起止；AudioClip 则直接把秒数换成采样帧。控制事件同帧顺序为 note-off → control → note-on；`ensure_pedal_release` 在轨道末尾踏板仍按下时补 CC64=0。`soundfont::render_notes` 把事件变成 note-on/off、CC、pitch bend 并按帧推进合成器；同一音高的重叠音符会分配不同 channel，控制事件广播到该轨实际使用的所有 channel。Session 的播出跨度取“MIDI 拍数按 tempo 换算的秒数”和“audio clip 结束秒数”的较大者。
- **VST3 离线渲染**：`vst/host.rs` 与 `vst/render.rs` 通过 `vst3-host` 在 VST3 Offline 模式按 512 sample block 渲染，note-on/off 使用独立 NoteId 支持同音高重叠，CC/pitch bend/channel aftertouch/poly aftertouch 通过 `send_midi_event_at` 按 sample offset 调度，note-expression 通过 `send_note_expression_at` 发送；参数自动化每 64 sample 排队一次（`set_parameter_at`），源码参数覆盖在预设加载之后应用；插件报告的 latency 通过多渲染 latency 帧后裁掉开头补偿，尾音按插件报告值预留（0 或无限尾音使用保守默认），最终由统一裁尾逻辑处理静音。`check` 会加载插件并验证路径、MIDI 输入、单/双声道输出、预设文件、参数目标以及 note-expression 维度/目标音符。
- **效果参数自动化**：filter/EQ 用 `FixedSvf` 每 32 sample 更新系数，gain/saturate/delay 逐样本读取 `ParamLane`；reverb/chorus/limiter 有专门的动态实现（8-line Hadamard FDN 混响、4-tap LFO 合唱、联动 look-ahead 限幅），参数变化按拍位置连续更新。静态无 lane 时仍走原有 `fundsp` 节点，因此静态效果音色不变。
- **表达式事件与调度**：控制记录在 core 中有整数 tag 原始协议（0 CC、1 pitch bend、2 channel aftertouch、3 poly aftertouch、4 note expression）；VST3 note expression 的目标解析取 `start <= frame < end` 且最近起奏的同音高音符，`note-on` 同帧先于 expression 调度；SF2 对 aftertouch 发出警告（`rustysynth` 无对应处理），并拒绝 VST3 note expression。`%vst-note-expressions` 发现原语通过插件的 `INoteExpressionController` 枚举可用维度。
- **作曲标准库**：random/Euclid/scale/chord/voice-leading/swing/humanize 全在 `prelude.scm` 中用普通 Scheme 实现；随机数是显式 seed/state 的纯函数（32-bit LCG + xorshift 混合），Euclid 用 Bjorklund 分组算法，voice leading 以最小总移动选择八度位置；`swing` 会把第二半拍的事件移动 `amount * pair/2` 并扩展 span，`humanize` 用显式 seed 产生有界时间/力度扰动。
- **局部渲染与 watch**：`render::RenderRange { start_seconds, duration_seconds }` 仍然从帧 0 处理到窗口结束（保留 held notes/效果/延迟状态），但缓冲区只到窗口末尾并只返回 `[start,end)`；`build/play --from/--duration` 使用它；`watch` 轮询 `src/` 与资产的元数据（跳过 `target/`、`.git/`、`reference/`），收到变化后重新求值和渲染，出错时打印错误并继续等待。
- **VST3 进程隔离**：`src/bin/vst3-host-helper.rs` 实现 `vst3-host` 的 line-delimited IPC helper（headless，无 GUI），与 `mujic` 同为包内 binary targets；`cargo build` 会同时生成 `target/.../vst3-host-helper(.exe)`。宿主默认使用隔离模式（`VstInstrument::helper_pid()` 可观察），设置 `MUJIC_VST3_PROCESS_ISOLATION=0`/`in-process` 可切回进程内；helper 的崩溃不会杀死渲染进程，会以明确错误上报。CLAP 后端未实现（优先完成 VST3 隔离；后端边界仍集中在 `vst/`，便于以后增加）。
- **总线求和顺序**：`render::bus_processing_order` 对总线图做后序 DFS（子总线先于父总线），并在发现环时报错；每个总线的缓冲独立应用效果、增益/声像，再加到父总线。
- **尾音与裁剪**：每级效果提供保守的 `tail_seconds()`；总渲染长度 = 编排跨度 + 最长路径尾音 + 0.25 s 安全余量。渲染结束后若末尾静音低于阈值，裁到 session 跨度与最后一个可闻采样中的较大者。limiter 的尾音估算使用 `max(attack, 0.5) + 0.05`，为自动化 look-ahead 留足缓冲。
- **安全上限**：超过 0.97 峰值时整体归一到 0.97（纯增益保护，不是压缩器）；非有限采样直接报错；单次渲染上限 900 秒。
- **依赖**：`rustysynth 1.3`（SoundFont 离线合成）、`vst3-host 0.12`（VST3 乐器宿主，关闭默认的实时音频，启用 `process-isolation`，纯 Rust `vst3 0.3` 绑定，不需要 Steinberg SDK）、`fundsp 0.23`（DSP 节点/效果，关闭了不需要的文件加载特性）、`hound 3.5`（WAV I/O）、`rubato 5.1`（FFT 重采样）、`rustfft 6`（分析用 FFT）、`symphonia 0.5`（MP3/M4A/AAC/FLAC/OGG 分析解码）、`steel-core 0.8.3`（Scheme VM）、`serde_json`（进程隔离 IPC）、`toml_edit`、`clap`、`anyhow`、`num-rational`。`Cargo.lock` 已锁定。

## 验证

```text
cargo test --offline      # 57 个测试通过（30 个单元测试 + 26 个集成测试 + 1 个渲染快照测试；另有 1 个需真实 VST3 插件的 ignored 测试）
cargo clippy --offline --all-targets -- -D warnings   # 无警告
```

集成测试按领域拆分：`tests/engine.rs`、`scheme.rs`、`stdlib.rs`、`automation.rs`、`vst.rs`、`cli.rs`、`examples.rs`（共享辅助在 `tests/common/`），渲染行为快照在 `tests/characterization.rs`。

真实 VST3 插件的端到端测试（加载、进程隔离 helper、参数枚举、预设保存/恢复、参数覆盖、自动化、CC/pitch bend/pedal/aftertouch 事件、离线渲染、`vst-parameters` 原语）默认忽略，可用本机任意 VST3 乐器手动运行：

```bash
MUJIC_TEST_VST3="C:/Program Files/Common Files/VST3/Massive.vst3" \
  cargo test --offline --test vst vst3_instrument -- --ignored --nocapture
```

测试覆盖：Lisp `phrase` 记谱（音名 voice、小节校验、和弦、休止、力度与错误输入）、生成的音名绑定、Pattern 标准库变换（`seq`/`par`/`stretch`/`repeat`/`echo`/`velocity-ramp`、`swing`、`humanize` 与 `phrase` 校验）、Pattern 事件/控制事件与普通列表往返（CC、pitch bend、sustain/expression、channel/poly aftertouch、VST note expression、`controls` 追加与变换、转调移调音高）、控制事件校验与越界错误、SF2 渲染的 sustain 踏板/CC11 expression/pitch bend 实际音频效果、SF2 aftertouch 警告与 note-expression 拒绝、作曲标准库（可复现随机序列/random-int/random-choice/chance、Euclid E(3,8)、音阶、和弦、voice leading、swing、humanize）、参数事件解析与 track/bus gain/pan 自动化渲染（step/ramp、未知目标/重叠/越界校验）、效果节点参数自动化（lowpass 扫频、bus/master gain 自动化、reverb/chorus/limiter 全参数自动化、未知参数/越界/未知索引校验、延迟动态参数、自动化 reverb/chorus/limiter 单元测试）、VST 源与参数目标列表解析/校验、VST3 参数 ID/唯一名字解析与 note-expression 目标解析（单元测试）、VST helper 协议与进程隔离 Massive 实测、局部渲染（与完整混音切片一致、边界校验、CLI `build --from/--duration`、`watch --once` 预览）、源位置诊断（`phrase` 报错、未知总线、automation 交叉引用、参数事件构造、缺失资产/插件、clip 重叠的 `path:line:col` 与工程路径上下文）、音名解析、manifest、WAV 往返、44.1k→48k 重采样、symphonia 回退解码、fundsp 延迟/混响/滤波/EQ/饱和/合唱/增益/限幅与立体声展开、chroma 偏移与速度对齐、SoundFont 渲染与重叠音符（含 clip 截断/丢弃/控制事件计数）、音频轨道按秒线性拼接、双手复调 + 持续音 + 十六分音符纹理的渲染、总线/主总线效果与尾音、嵌套总线、未知总线/环/轨道名重复/clip 重叠的校验，通过 Scheme `evaluate_source` 构建音频轨道并渲染与函数式效果链，`mujic analyze` 的响度/频谱/立体声/JSON 指标，以及 `examples/servant-of-the-lake` 实际乐曲示例的 84 拍 / 267 音符完整校验（0 丢弃、0 截断；演奏层控制事件与 34 个自动化事件完整保留、无警告）；`tests/characterization.rs` 对混合渲染与局部窗口渲染的帧数、峰值、能量和加权校验和做确定性快照回归。

## 第三方资产说明

演示工程携带的 `templates/project/assets/soundfonts/florestan-subset.sf2`（17 个 GM 音色）来自 MIT 许可的 [TinySoundFont](https://github.com/schellingb/TinySoundFont) 仓库 `examples/` 目录，文件名指向 Nando Florestan 的 Florestan SoundFont 系列。它被用作开箱即用的开发/演示音色；在把音色库用于正式分发前，请核对 SoundFont 素材本身的授权，或换成你自己的 `.sf2` 并更新 `src/instruments/*.scm`。详见工程内的 `assets/soundfonts/NOTICE.md`。

## 许可证

本项目代码以 [MIT](./LICENSE) 许可证开源，版权归 dynamder 所有。

示例音乐及第三方资产（如 SoundFont）版权归各自权利人所有；参考录音与参考谱扫描文件已通过 `.gitignore` 排除，不随仓库分发。

## 当前边界与下一步

- **VST3 乐器宿主与进程隔离**：支持 `.vst3` 乐器插件、`.vstpreset`/`.json` 预设、源码参数覆盖、参数枚举、音符、CC/pitch bend/channel aftertouch/poly aftertouch、VST3 note expression、参数事件自动化、transport、延迟补偿与尾音。默认通过包内 `vst3-host-helper` 子进程隔离（`MUJIC_VST3_PROCESS_ISOLATION=0` 可切回进程内）；崩溃的 helper 不会带走主进程，但当前不会自动重试/恢复渲染，helper 二进制需与 `mujic` 一同部署。当前限制：仅单/双声道输出、没有插件 GUI、插件输出不保证 bit-exact、参数值为归一化 `0..1`（工程源码中无法直接写 Hz/dB 工程值，需用 `vst-parameters` 的归一化默认值/步进取值）；不做插件效果器，CLAP 后端未实现（优先完成 VST3 隔离）。真实插件测试见上方 `MUJIC_TEST_VST3`。详见 `docs/core-primitives.md`。
- **表达式/控制事件**：Pattern 可携带任意 CC（含 sustain/踏板、expression、modulation、volume、pan）、pitch bend、channel-aftertouch、poly-aftertouch 与 VST3 note-expression。VST3 音符用独立 NoteId 支持同音高重叠，note-expression 指向该音高最近起奏且仍在发声的音符；SF2 对 CC/pitch bend/踏板生效，但 `rustysynth` 忽略 aftertouch（有警告），SoundFont 轨道不能使用 note-expression。仍不支持 program change 自动化或每 clip 独立音色（一条 MIDI 轨固定一个 SoundFont 预设或一个 VST3 乐器）；VST3 固定 MIDI 通道 1，SF2 重叠同音高音符分散到多 channel 并广播控制事件。articulation 用普通 keyswitch 音符/CC（或支持压力/note-expression 的 VST3 乐器的对应事件）表达。
- **核心与标准库已分层**：`phrase`/`bar` 校验、`transpose/stretch/velocity-ramp/echo/repeat`、控制事件、Pattern 列表协议、DAW 构造子，以及 random/Euclid/scale/chord/voice-leading/swing/humanize 都在 `src/prelude.scm`；`src/primitives.rs` 与 `src/primitives/` 只保留 `%make-pattern`、事件/数据校验、I/O、效果与渲染原语。种子和随机状态完全显式，不存在隐藏全局随机状态。
- **源位置诊断已接入**：构造器值携带调用点 `path:line:column`，`check`/`build` 的校验、自动化和资产/插件/预设错误会指向定义位置并给出工程路径；求值期错误由 Steel 展示用户源行。
- **速度单一，拍号不进入 session**：整首曲子一个 BPM，没有速度图；`session` 不保存拍号，小节校验由 `phrase` / `phrase-in` 的每小节拍数和 `bars` 的可选参数显式给出（默认 4 拍/小节）。MIDI 位置随 tempo 换算成秒，audio clip 则固定在绝对秒轴上，换 tempo 时二者不会自动按小节重新对齐；audio 不做时间拉伸。
- **Audio clip 直接导入多格式**（WAV/MP3/M4A/AAC/FLAC/OGG，单声道/立体声；WAV ≤32-bit PCM/float）；没有淡入淡出、交叉淡化、loop 模式、warp 或切片。
- **音频效果节点与自动化**：延迟、混响、高低通、bell/low-shelf/high-shelf EQ、tanh 软饱和、双 LFO 立体声合唱、look-ahead 限幅；track/bus/master 的 gain/pan 与**全部内置效果参数**（含 reverb/chorus/limiter）都可自动化。自动化路径使用动态 DSP（8-line FDN 混响、4-tap 合唱、联动 look-ahead 限幅），静态路径仍使用原 `fundsp` 节点；limiter 自动化时 look-ahead 取 lane 中最大 attack 时间。仍没有压缩器、侧链和独立 send 量（可用多总线与增益近似）。效果函数可以任意命名组合，所有节点仍是离线 block 处理。
- **音色与动态参考已用演奏音频校准（重制版）**：本地参考录音是完整曲目（不随仓库分发），节选经 `mujic align` 对齐到约 2.08 s 处（速度比例 1.256，约 ♩=71.7，chroma 相似度 0.830）；`servant-of-the-lake` 用 `humanize`、CC11/CC64 演奏层、bus gain 电平骑乘与 lowpass cutoff 自动化，把动态与频谱重新校准到参考开头节选（参考：peak -10.53 / RMS -25.13 dBFS、crest 14.60 dB、dyn-range 5.41 dB、corr 0.448、side/mid -4.19 dB、centroid 296 Hz、rolloff95 551 Hz；当前渲染：peak -10.52 / RMS -25.14 dBFS、crest 14.61 dB、dyn-range 5.74 dB、corr 0.454、side/mid -4.25 dB、centroid 304 Hz、rolloff95 551 Hz）。剩余差异主要是演示 SoundFont 与真实钢琴录音在低电平泛音/噪声段（4–8 kHz 与 8–16 kHz）以及动态范围 0.3 dB 上的差别。
- **依赖包机制尚未接线**：`Mujic.toml` 的 `[dependencies]` 能解析，但非空会明确报错；本地 path 乐器库/效果库/素材库、`Mujic.lock`、registry 都还没做。
- **`tests/`、`examples/` 只是布局占位**：还没有 `mujic test` 或 `--example`；`src/fx/` 已在 `examples/servant-of-the-lake` 中作为效果模块目录使用，模板工程里仍是预留。
- **离线、单文件输出与局部预览**：最大 900 秒，48 kHz/16-bit 立体声；`build --from/--duration` 与 `play --from/--duration` 可输出/试听局部窗口，预览写入 `target/<包名>.preview.wav`。局部窗口仍从帧 0 处理以保证效果状态准确，因此耗时随窗口末尾线性增长而不是与起点无关；没有实时引擎、分轨导出或真正的跳转渲染缓存。`mujic play` 依赖系统播放器，未在无声卡环境实测。
- **watch 模式**：轮询项目源码与资产元数据（跳过 `target/`、`.git/`、`reference/`），变化后重新求值并渲染；没有原生文件系统事件通知、增量编译或只重渲染受影响轨道；渲染错误会打印并等待下一次修改。`--once` 用于脚本/CI 单次预览。
- **SoundFont 尾音是保守估计**：`rustysynth` 不暴露最长 release 时间，当前固定预留 3 秒（再叠加效果尾音），因此渲染缓冲通常比实际成品长，末尾由裁尾逻辑处理。
- **VST3 隔离边界**：helper 进程隔离覆盖硬崩溃和卡死超时（由 `vst3-host` 协议处理），但当前每次渲染失败直接报错，不自动重跑；CLAP 后端留作后续，当前接口边界已集中在 `src/vst.rs` 与 `src/vst/`。

原语协议与引擎边界见 [docs/core-primitives.md](docs/core-primitives.md)。后续可选方向：插件效果器/CLAP 后端、压缩器/侧链/独立 send、真正跳过前置处理的快速试听（带预卷/状态缓存）、更多和声/约束生成与工程依赖机制。`mujic align`/`mujic analyze` 保持辅助工具定位，不作为核心卖点。
