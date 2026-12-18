# servant-of-the-lake

用 mujic 编写的钢琴曲 **Servant of the Lake**（作曲 Victor Butzelaar；参考谱由 poulethope 制谱）。

- 21 小节，4/4，♩ = 90（84 拍 = 56 秒，另加混响/限幅尾音）；两个升号调号（F#、C#）。
- 代码分三层：`src/motifs.scm`（短动机：主题、长音、快速波浪、左手分解和弦等 1 小节音型）→ `src/sections.scm`（右手/左手的 A1、A2、A3、B、C 段落组合）→ `src/score.scm`（把段落顺序拼成 `right-hand` / `left-hand`）。
- 267 个音符事件：右手 99、左手 168。谱面上的延音线已合并成单个持续音（例如第 2 小节的 F#4 `15/4` 拍、第 15–16 小节的 B4 `31/4` 拍、第 19–20 小节的 D4 `8` 拍）；第 18 小节右手开头保留 1 拍休止。
- 力度：默认力度 90；左手 23 个 `>` 重音写作第三参 `110`；第 13、14、21 小节右手的 `< >` 发夹线用 `(velocity-ramp 55 100)` / `(velocity-ramp 100 55)` 塑形。
- 音源：`src/instruments/piano.scm` 使用内置 SoundFont 的 bank 0 / program 2 “Piano”；它实际输出接近双单声道、偏暗，因此效果链承担了音色塑形与立体声展开。
- 参考谱扫描：`assets/servant-of-the-lake-score.jpg`（用户提供的原始谱面，已加入 `.gitignore`，不随仓库分发）。

## 效果链（函数式）

音频效果全部是 `Fx -> Fx` 函数，用与 Pattern 效果相同的 `pipe` 组合；`(fx)` 是空链，`fx-chain` 是 `(pipe (fx) ...)` 的简写。串行用 `pipe`，并行/空间路由用 `bus`，干湿比由节点参数控制。

- **参考音频与对齐**：`reference/「锈湖」湖之仆从｜Servant of the Lake.m4a`（已加入 `.gitignore`，不随仓库分发）是完整曲目（143.79 s），本工程只实现开头 21 小节节选（90 BPM / 56 s）。用 `mujic align` 做 12 维 chroma 互相关，定位到节选对应参考 **2.11 s** 开始、速度比例 **1.256**（参考演奏约 **♩=71.7**，即 79.6% 速度），相似度 **0.817**；即参考完整版比谱面 90 BPM 的节选更慢，且包含后续段落。
- **轨道插入 `muted-piano`**（`src/fx/muted_piano.scm`，左右手两条轨道共用）：
  `highpass 55 Hz` → `low-shelf 70 Hz +3.5 dB` → `low-shelf 130 Hz +12 dB` → `bell 90 Hz Q1.2 +11.5 dB` → `bell 200 Hz +0.5 dB` → `bell 400 Hz Q1.2 -3.5 dB` → `bell 800 Hz Q1.2 -1.5 dB` → `saturate drive 2.4 / mix 0.38` → `lowpass 650 Hz Q0.7` → `high-shelf 4.5 kHz -10 dB` → `bell 1.5 kHz +2 dB` → `bell 3 kHz +2 dB` → `chorus 0.22 Hz / depth 4 ms / mix 0.38`。
  这是对齐参考后得到的“毛毡/闷钢琴 + 低频房间”暗色音色：低频厚、500 Hz 以上快速滚降、4 kHz 以上几乎消失；软饱和放在低通前，谐波会被低通收掉，合唱把单声道 SoundFont 展开成宽立体声。
- **左右手分轨**（`src/tracks/piano.scm`）：右手 `piano-right` 增益 2.0 / pan +0.70，左手 `piano-left` 增益 0.58 / pan −0.70，都路由到 `music-bus`。分轨声像与手部音区结合，让 side/mid 与左右平衡贴近参考。
- **总线空间 `room`**（`src/fx/room.scm`）：参数化高阶函数 `(room wet)`，当前 `(room 0.35)` 是 `reverb(room=20 m, decay=2.8 s, damping=0.55, mix=0.35)`；总线增益 0.98。
- **主总线 `master-glue`**（`src/fx/master_glue.scm`）：`highpass 28 Hz` → `low-shelf 90 Hz +0.5 dB` → `audio-gain +12 dB` → `limiter 5 ms / 120 ms` → `audio-gain -10.5 dB`。用提升后限幅再衰减的方式压住峰值，使响度/峰值关系贴近参考。
- 效果设计依据：
  - Rusty Lake 官方 devlog 说明主题由 Victor Butzelaar 在钢琴上作曲并录制，气质是亲密、带氛围的原声钢琴（[Devlog 3](https://blog.rustylake.com/servant-of-the-lake-devlog-3-the-sounds-of-servant-of-the-lake/)）；
  - 粉丝音频指南把这一系列/本作的钢琴描述为 “muted piano motifs”，整体强调氛围与空间感（[Soundtrack and Audio Guide](https://servantofthelake.wiki/guides/soundtrack/)）；
  - 最终参数以用户提供的完整钢琴演奏参考 + `mujic align`/`mujic analyze` 的实测指标为准，而不是仅凭文字描述。

对齐后的节选对比（`mujic align <reference> <render> --excerpt-seconds 56 --excerpt-bpm 90`；参考按 70.34 s 对应节选切片，渲染截取 56 s 谱面跨度）：

| 指标 | 参考节选 | 当前渲染 |
| --- | ---: | ---: |
| peak dBFS | -10.53 | -11.25 |
| RMS dBFS | -25.13 | -25.33 |
| crest dB | 14.60 | 14.08 |
| dyn-range dB | 5.46 | 7.83 |
| stereo correlation | 0.448 | 0.461 |
| side/mid dB | -4.19 | -4.33 |
| L/R balance dB | +0.06 | +0.02 |
| spectral centroid | 296 Hz | 308 Hz |
| rolloff85 / rolloff95 | 445 / 551 Hz | 434 / 586 Hz |
| 63–125 / 125–250 / 250–500 Hz | -10.7 / -3.4 / -4.1 dB | -10.6 / -4.5 / -3.2 dB |
| 500–1k / 1k–2k / 2k–4k Hz | -11.9 / -23.2 / -36.0 dB | -11.1 / -23.4 / -35.8 dB |

仍在的差异：当前动态范围比参考宽约 2.4 dB（参考可能含环境声/更平的演奏力度，或经过母带处理），Reference 的 4–8 kHz / 8–16 kHz 能量极低（-65/-72 dB 级别），当前对应为 -60/-82 dB；另外演示 SoundFont 是合成音色、参考是真实原声钢琴录音，音色细节不可能仅靠效果器完全一致。

对齐与对比可复现：

```bash
./target/release/mujic.exe align \
  "examples/servant-of-the-lake/reference/「锈湖」湖之仆从｜Servant of the Lake.m4a" \
  examples/servant-of-the-lake/target/servant-of-the-lake.wav \
  --excerpt-seconds 56 --excerpt-bpm 90
```

## 布局

```text
Mujic.toml               包名、版本、依赖
src/main.scm             入口：定义 (main)，返回一个 session 值
src/lib.scm              可复用的作品定义（乐谱、轨道、效果、session）
src/motifs.scm           短动机库：主题/长音/快速波浪/左手分解和弦等 1 小节音型
src/sections.scm         段落组合：右手/左手的 A1、A2、A3、B、C
src/score.scm            总谱：把段落顺次拼成 right-hand / left-hand
src/instruments/piano.scm SoundFont 钢琴音源模块
src/fx/muted_piano.scm   轨道音色链（EQ / 饱和 / 合唱）
src/fx/room.scm          总线混响（参数化高阶效果函数）
src/fx/master_glue.scm   主总线清理与限幅
src/tracks/piano.scm     左右手两条 MIDI 轨道、clip、路由、增益/声像
src/plan.scm             总线、主总线效果与 session
assets/soundfonts/       SoundFont (.sf2) 资产
assets/samples/          预留：WAV 采样素材
reference/               本地参考音频（M4A，已加入 .gitignore，不随仓库分发）
tests/                   预留：事件、音频指标检查
examples/                预留：同一素材的其他编排
target/                  构建产物（已加入 .gitignore）
```

## 命令

```text
mujic check    只求值并校验作品，不写音频
mujic build    离线渲染到 target/servant-of-the-lake.wav
mujic play     构建后用系统播放器打开 WAV
mujic analyze  分析音频文件，或多个文件并排对比（参考文件放第一个）
mujic align    用 chroma 互相关在完整参考中定位节选并对比指标
```

从仓库根目录运行：

```bash
./target/release/mujic.exe check examples/servant-of-the-lake
./target/release/mujic.exe build examples/servant-of-the-lake
./target/release/mujic.exe analyze examples/servant-of-the-lake/target/servant-of-the-lake.wav
```

`mujic analyze` 支持 WAV / MP3 / M4A / AAC / FLAC / OGG（symphonia 解码），输出峰值/RMS/crest/动态范围、立体声相关度/side-mid/左右平衡、频谱重心/85%/95% rolloff/平坦度，以及 `<63 Hz … 16k+` 十段频谱；`--json` 可输出机器可读结果。

## 记谱约定（参见仓库根 README）

- Pattern 单位是**拍**：音名在 prelude 里是 Scheme voice，`(b4 3/4)` 表示 B4 持续 3/4 拍；第三参是力度如 `(b3 1/2 110)`。
- 休止用 `(silence 1)`（Steel 内建的 `rest` 是列表取尾函数）。
- `bar` 分组并校验每小节恰好 4 拍；跨小节延音的自由长度片段（第 15–16、19–20 小节）作为普通 Pattern 直接接在 `phrase` 中。
- `midi-clip` 的 `at`/`length` 用拍/小节（`(bars 21)` = 84 拍）。
- 资产路径（SoundFont、WAV）相对工程根目录解析；只有 `mujic build` 会写文件。

## 说明与边界

- 参考谱是用户提供的图片，提取数据与核对报告在仓库 `scratch/servant-score/`（`score.json`、`REPORT.md`、`motifs_draft.scm`）；工程内只保留了可读的 Lisp 乐谱。若要重新分发此曲目的谱面/音频，请自行确认原作品的版权许可。
- 目前没有圆滑线/断奏等 articulation 事件模型：左右手按谱面时值起音，圆滑线不改变音高与时值；第 12 小节右手两音带断奏点的 portato 也按完整四分音符演奏。
- 音色与动态受 SoundFont 限制（演示用子集音色、单声道、偏暗）；`velocity-ramp` 只改变 MIDI 力度，没有 CC/踏板自动化。当前效果链已按参考演奏开头节选校准；动态范围仍略宽、4–8k/8–16k 极低能量段略有差异，换真实钢琴采样或 VST 音源后可以进一步缩小音色差异。
