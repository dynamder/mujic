# servant-of-the-lake

用 mujic 编写的钢琴曲 **Servant of the Lake**（作曲 Victor Butzelaar；参考谱由 poulethope 制谱）。这是在新原语（表达式/CC、演奏层 `humanize`、参数自动化、局部试听/watch）落地后的**重制版**：保留 267 个谱面音符原样，用普通 Scheme 数据增加了一次“有人味的演奏”和针对参考录音的自动化校准。

- 21 小节，4/4，♩ = 90（84 拍 = 56 秒，另加混响/限幅尾音）；两个升号调号（F#、C#）。
- 代码分四层：
  1. `src/motifs.scm`（短动机：主题、长音、快速波浪、左手分解和弦等 1 小节音型）→ `src/sections.scm`（A1/A2/A3/B/C 段落）→ `src/score.scm`（把段落拼成纯音符的 `right-hand` / `left-hand`）；
  2. `src/performance.scm`（演奏层：`humanize` 微扰、CC11 expression 曲线、CC64 踏板）；
  3. `src/automation.scm`（参数自动化：总线增益电平骑乘、两轨 lowpass cutoff 明暗呼吸）；
  4. `src/tracks/piano.scm` + `src/plan.scm`（左右手分轨、插入效果、总线/主总线与 session 组装）。
- 267 个音符事件：右手 99、左手 168。谱面上的延音线已合并成单个持续音（例如第 2 小节的 F#4 `15/4` 拍、第 15–16 小节的 B4 `31/4` 拍、第 19–20 小节的 D4 `8` 拍）；第 18 小节右手开头保留 1 拍休止。
- 力度：默认力度 90；左手 23 个 `>` 重音写作第三参 `110`；第 13、14、21 小节右手的 `< >` 发夹线用 `(velocity-ramp 55 100)` / `(velocity-ramp 100 55)` 塑形，并叠加右手 CC11 的渐强/渐弱。
- 音源：`src/instruments/piano.scm` 使用内置 SoundFont 的 bank 0 / program 2 “Piano”；重制后左右手增益/声像与 EQ 链按参考节选重新校准。
- 参考谱扫描：`assets/servant-of-the-lake-score.jpg`（用户提供的原始谱面，已加入 `.gitignore`，不随仓库分发）。

## 演奏层（`src/performance.scm`）

全部是普通 Scheme 函数，把 `score.scm` 的纯 Pattern 变成带控制事件的 Pattern；音符总数和谱面时值不变：

- **确定性人手感**：左右手分别 `(humanize 1701 1/160 2)` / `(humanize 2701 1/160 2)`，时间抖动约 ±1/160 拍（90 BPM 下约 ±4 ms），力度抖动 ±2。`humanize-score` 把结果收回 84 拍 span，末尾音符不会被 clip 截断（`check`：0 丢弃、0 截断）。
- **CC11 expression（右手）**：12 段包络（348 个 CC11 事件，1/4 拍分辨率）——A1/A2/A3 逐段打开，第 13/14/21 小节按谱面发夹线做渐强渐弱，C 段收束。
- **CC11 expression（左手）**：21 个小节级目标值的平滑包络（357 个 CC11 事件），A 段低音区/厚织体略收，让高音区的 B、C 长音浮出来；与总线增益自动化配合压平动态。
- **CC64 踏板**：每小节 legato 换踏板——小节线处先抬踏板让旧和声释放，新和声起音后 1/64 拍再踩下；右手快速十六分小节（第 13、14、21 小节）跳过踏板，避免颗粒糊成一片。左手 21 小节全踏板、右手其余 18 小节踏板；`check` 显示两轨分别为 384 / 399 个控制事件，无 aftertouch/note-expression 警告（SF2 上这些事件会被忽略/拒绝）。

## 参数自动化（`src/automation.scm`）

Session 第五个参数接收普通列表数据 `(param at target value)` / `(param-ramp start end target from to)`；全部由 Scheme 函数生成：

- **总线增益电平骑乘**：`music-bus` 的 gain 用 21 小节中心锚点（第 b 小节中心 = `4*b + 2` 拍）生成 22 段平滑 ramp，跟随参考录音开头 21 小节的逐小节能量，与 `performance.scm` 的声部 expression 相互独立。
- **轨道 lowpass 自动呼吸**：左右手插入链的 `(audio-lowpass 570 0.7)` 是第 9 个节点（0 起下标 8），用 6 段 ramp 在 558–586 Hz 之间缓慢移动（A 段逐渐收暗，B/C 段开头再打开）；启用 lane 后走逐样本更新的动态 SVF 路径（与静态节点实测一致）。
- 共 34 个参数事件（22 个 bus gain + 2×6 个 cutoff）。总线混响、合唱、限幅器等虽已支持自动化，本作品为保持参考校准后的静态音色未给它们加 lane。

## 效果链（函数式）

音频效果全部是 `Fx -> Fx` 函数，用与 Pattern 效果相同的 `pipe` 组合；`(fx)` 是空链，`fx-chain` 是 `(pipe (fx) ...)` 的简写。串行用 `pipe`，并行/空间路由用 `bus`，干湿比由节点参数控制。

- **参考音频与对齐**：`reference/「锈湖」湖之仆从｜Servant of the Lake.m4a`（已加入 `.gitignore`，不随仓库分发）是完整曲目（143.79 s），本工程只实现开头 21 小节节选（90 BPM / 56 s）。用 `mujic align` 做 12 维 chroma 互相关，定位到节选对应参考 **2.08 s** 开始、速度比例 **1.256**（参考演奏约 **♩=71.7**，即 79.6% 速度），相似度 **0.830**；即参考完整版比谱面 90 BPM 的节选更慢，且包含后续段落。
- **轨道插入 `muted-piano`**（`src/fx/muted_piano.scm`，左右手两条轨道共用）：
  `highpass 82 Hz Q0.7` → `low-shelf 70 Hz +6.5 dB` → `low-shelf 130 Hz +13.7 dB` → `bell 90 Hz Q1.2 +11.5 dB` → `bell 200 Hz Q0.8 +5.0 dB` → `bell 400 Hz Q1.2 -6.3 dB` → `bell 800 Hz Q1.2 -2.3 dB` → `saturate drive 2.4 / mix 0.38` → `lowpass 570 Hz Q0.7` → `high-shelf 4.5 kHz -10 dB` → `bell 1.5 kHz Q1.0 +6.0 dB` → `bell 3 kHz Q1.0 +2.2 dB` → `chorus 0.22 Hz / depth 4 ms / mix 0.38`。
  这是对齐参考后得到的“毛毡/闷钢琴 + 低频房间”暗色音色：低中频厚、500 Hz 以上快速滚降、4 kHz 以上几乎消失；软饱和放在低通前，谐波会被低通收掉，合唱把单声道 SoundFont 展开成宽立体声。
- **左右手分轨**（`src/tracks/piano.scm`）：右手 `piano-right` 增益 2.0 / pan +0.70，左手 `piano-left` 增益 0.367 / pan -0.70，都路由到 `music-bus`。分轨声像与手部音区结合，让 side/mid 与左右平衡贴近参考；bus gain 自动化和左右手 expression 共同稳定动态。
- **总线空间 `room`**（`src/fx/room.scm`）：参数化高阶函数 `(room wet)`，当前 `(room 0.35)` 是 `reverb(room=20 m, decay=2.8 s, damping=0.55, mix=0.35)`；总线静态增益 0.98（由自动化 lane 接管）。
- **主总线 `master-glue`**（`src/fx/master_glue.scm`）：`highpass 28 Hz` → `low-shelf 90 Hz +0.5 dB` → `audio-gain +12.10 dB` → `limiter 5 ms / 120 ms` → `audio-gain -9.75 dB`。用提升后限幅再衰减的方式压住峰值，按重制后的混音重新校准 peak/RMS/crest。
- 效果设计依据：
  - Rusty Lake 官方 devlog 说明主题由 Victor Butzelaar 在钢琴上作曲并录制，气质是亲密、带氛围的原声钢琴（[Devlog 3](https://blog.rustylake.com/servant-of-the-lake-devlog-3-the-sounds-of-servant-of-the-lake/)）；
  - 粉丝音频指南把这一系列/本作的钢琴描述为 “muted piano motifs”，整体强调氛围与空间感（[Soundtrack and Audio Guide](https://servantofthelake.wiki/guides/soundtrack/)）；
  - 最终参数以用户提供的完整钢琴演奏参考 + `mujic align`/`mujic analyze` 的实测指标为准，而不是仅凭文字描述。

对齐后的节选对比（`mujic align <reference> <render> --excerpt-seconds 56 --excerpt-bpm 90`；参考按 70.34 s 对应节选切片，渲染截取 56 s 谱面跨度）：

| 指标 | 参考节选 | 当前渲染 |
| --- | ---: | ---: |
| peak dBFS | -10.53 | -10.52 |
| RMS dBFS | -25.13 | -25.14 |
| crest dB | 14.60 | 14.61 |
| dyn-range dB | 5.41 | 5.74 |
| stereo correlation | 0.448 | 0.454 |
| side/mid dB | -4.19 | -4.25 |
| L/R balance dB | +0.05 | +0.09 |
| spectral centroid | 296 Hz | 304 Hz |
| rolloff85 / rolloff95 | 445 / 551 Hz | 434 / 551 Hz |
| 63–125 / 125–250 / 250–500 Hz | -10.69 / -3.44 / -4.08 dB | -11.88 / -4.12 / -3.27 dB |
| 500–1k / 1k–2k / 2k–4k Hz | -11.86 / -23.18 / -35.96 dB | -11.50 / -23.29 / -35.55 dB |
| 4k–8k / 8k–16k / 16k+ Hz | -65.46 / -71.57 / -83.49 dB | -60.93 / -78.79 / -83.18 dB |

重制后 peak / RMS / crest、stereo correlation / side-mid / L/R balance 与 rolloff95 都很接近参考；动态范围从旧版约 7.8 dB 降到 5.74 dB（参考 5.41 dB），chroma 相似度从 0.817 提升到 0.830。仍在的差异：频谱重心仍高约 8 Hz、rolloff85 低约 12 Hz；4–8 kHz 与 8–16 kHz 极低能量段仍有约 4.5 / -7.2 dB 差异（演示 SoundFont 与真实原声钢琴录音的噪声/泛音结构不同）；低中频 125–250 Hz 略少、250–500 Hz 略多。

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
src/lib.scm              可复用的作品定义（乐谱、演奏层、自动化、轨道、效果、session）
src/motifs.scm           短动机库：主题/长音/快速波浪/左手分解和弦等 1 小节音型
src/sections.scm         段落组合：右手/左手的 A1、A2、A3、B、C
src/score.scm            总谱：把段落顺次拼成纯音符的 right-hand / left-hand
src/performance.scm      演奏层：humanize、CC11 expression 曲线、CC64 legato 踏板
src/automation.scm       参数自动化：bus gain 电平骑乘、轨道 lowpass cutoff 呼吸
src/instruments/piano.scm SoundFont 钢琴音源模块
src/fx/muted_piano.scm   轨道音色链（EQ / 饱和 / 低通 / 合唱）
src/fx/room.scm          总线混响（参数化高阶效果函数）
src/fx/master_glue.scm   主总线清理与限幅
src/tracks/piano.scm     左右手两条 MIDI 轨道、clip、演奏/控制层、路由、增益/声像
src/plan.scm             总线、主总线效果、automation 与 session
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
mujic play     构建后用系统播放器打开 WAV；带 --from/--duration 时渲染 preview 并试听
mujic watch    监听源码/资产变化并重渲染；--once 只渲染一次
mujic analyze  分析音频文件，或多个文件并排对比（参考文件放第一个）
mujic align    用 chroma 互相关在完整参考中定位节选并对比指标
```

从仓库根目录运行：

```bash
./target/release/mujic.exe check examples/servant-of-the-lake
./target/release/mujic.exe build examples/servant-of-the-lake
./target/release/mujic.exe analyze examples/servant-of-the-lake/target/servant-of-the-lake.wav

# 局部试听与监听（B 段从第 32 秒开始；预览写入 target/servant-of-the-lake.preview.wav）
./target/release/mujic.exe play  examples/servant-of-the-lake --from 32 --duration 8
./target/release/mujic.exe watch examples/servant-of-the-lake --from 32 --duration 8
```

`mujic analyze` 支持 WAV / MP3 / M4A / AAC / FLAC / OGG（symphonia 解码），输出峰值/RMS/crest/动态范围、立体声相关度/side-mid/左右平衡、频谱重心/85%/95% rolloff/平坦度，以及 `<63 Hz … 16k+` 十段频谱；`--json` 可输出机器可读结果。

## 记谱约定（参见仓库根 README）

- Pattern 单位是**拍**：音名在 prelude 里是 Scheme voice，`(b4 3/4)` 表示 B4 持续 3/4 拍；第三参是力度如 `(b3 1/2 110)`。`score.scm` 只记谱面音符，不直接写控制事件。
- 休止用 `(silence 1)`（Steel 内建的 `rest` 是列表取尾函数）。
- `bar` 分组并校验每小节恰好 4 拍；跨小节延音的自由长度片段（第 15–16、19–20 小节）作为普通 Pattern 直接接在 `phrase` 中。
- `midi-clip` 的 `at`/`length` 用拍/小节（`(bars 21)` = 84 拍）。
- 演奏层只附加/微扰 Pattern；`humanize` 后由 `humanize-score` 保持 84 拍 span，控制层通过 `layer-controls` 追加到同一 Pattern。
- 资产路径（SoundFont、WAV）相对工程根目录解析；只有 `mujic build` 会写文件。

## 说明与边界

- 参考谱是用户提供的图片，提取数据与核对报告在仓库 `scratch/servant-score/`（`score.json`、`REPORT.md`、`motifs_draft.scm`）；工程内只保留了可读的 Lisp 乐谱。若要重新分发此曲目的谱面/音频，请自行确认原作品的版权许可。
- 音符仍严格要求在 84 拍内：`humanize-score` 把每个音符的起止夹在 `[0, 84]`，因此 267 个音符在 `check` 中 0 丢弃、0 截断；谱面节奏与参考谱的唯一偏差是约 ±4 ms 的演奏微扰。
- 仍然没有显式的圆滑线/断奏 articulation 事件模型：左右手按谱面时值起音，圆滑线不改变音高与时值；第 12 小节右手两音带断奏点的 portato 也按完整四分音符演奏（只叠加 humanize 的微小时间/力度差异）。
- 音源是 SF2 演示钢琴，因此重制版只使用 SF2 支持的 CC（CC11 expression、CC64 踏板）：`rustysynth` 忽略 channel/poly aftertouch，SoundFont 轨道也不能使用 VST3 note-expression；如果换成支持这些维度的 VST3 钢琴，可以在 `performance.scm` 的同一控制层里追加 aftertouch/note-expression 事件。pitch bend 同样可用，但本曲音高不弯曲，未使用。
- 作曲标准库中的 Euclid / 随机 / 音阶和弦 / voice-leading / swing 没有强行套进这份固定乐谱：音符、节奏与段落来自参考谱，只有 `humanize` 作为演奏层使用显式 seed 的确定性微扰。参数自动化只给 bus gain 与轨道 lowpass 加了 lane；reverb / chorus / limiter 的动态参数路径已由引擎支持，但本作品保留静态校准音色。
- 局部渲染仍从帧 0 处理到窗口末尾以保证效果/持音状态准确；`watch` 跳过 `target/`、`.git/`、`reference/`，渲染错误不会退出监听。
