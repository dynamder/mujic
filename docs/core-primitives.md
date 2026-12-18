# 原语变更设计（Core Primitives）

> 状态：原型阶段 / MVP。日期：2026-12-18。
> 目标定位：**Lisp 本身就是产品**——AI 理解音乐后生成干净、可读、可改的 Scheme 工程，人类艺术家继续调整；工程是代码，离线确定性渲染出音频。
> 设计约束：代码优先、声明式/函数式风格、纯值组合、普通 Lisp 控制流；不引入 `Signal`/FRP、迷你记谱 DSL 或特殊求值器；原语保持小而正交，音乐知识留在标准库。

## 1. 核心与标准库的边界

- **语言核（Rust 原语 + 引擎数据类型）**：只负责无法用 Scheme 表达的东西——事件数据结构、参数事件调度、时间换算、音频/资源 I/O、声音源与效果原语、离线渲染、校验与诊断。
- **标准库（普通 Scheme）**：随机/种子、Euclid、概率、音阶/和弦/voice leading、swing/humanize、段落结构、Pattern 变换、常用效果链函数、小节校验、和声/约束生成。
- 判断标准：**若库作者能用现有原语 + 普通 Scheme 实现，就不进核心；否则必须补核心原语。**

## 2. MVP 范围（本次对齐）

- 音源：**SF2 + VST 乐器**，不做内置合成器/采样器/SFZ。
- 音频：**直接导入**常见格式并放置为 audio clip；不做切片、warp、时间伸缩。
- 效果：现有内置 `fundsp` 节点集合先保留；不做插件效果器宿主（宿主层设计成可复用，后置）。
- 工具：`analyze` / `align` 只是辅助工具，不进语言核、不做定位卖点。
- 非目标：GUI DAW、插件商店、实时引擎、只读分析视图以外的界面。

## 3. 现状原语审计（Batch 10 后）

当前核心原语（`src/primitives.rs` 注册、`src/primitives/` 按领域实现，均以 `%` 开头）只负责数据协议、校验、I/O 与渲染：

- Pattern 数据：`%make-pattern`、`%pattern-events`、`%pattern-controls`（原始整数标签记录，prelude 转成普通符号记录）、`%pattern-span`、`%check-cc`、`%check-pitch-bend`、`%check-channel-aftertouch`、`%check-poly-aftertouch`、`%check-note-expression`、`%pitch-number`
- Clip：`%midi-clip`、`%audio-clip`
- 音源：`%soundfont`、`%vst`、`%vst-parameters`、`%vst-note-expressions`
- 效果：11 个固定 `fundsp` 节点（delay/reverb/filter/EQ/saturate/chorus/gain/limiter）
- 路由/会话：`%midi-track`、`%audio-track`、`%bus`、`%check-param-event`、`%check-param-ramp`、`%session`

其余公开原语都在 `src/prelude.scm` 里用普通 Scheme 实现：`note`、音名 voice、`silence`、`chord`、`bar`、`bars`、`phrase`/`phrase-in`、`seq`/`par`、`transpose`/`stretch`/`velocity-ramp`/`echo`/`repeat`、`pattern-from-events`/`pattern-from-controls`/`pattern-with-controls`/`controls`、`cc`/`pitch-bend`/`sustain`/`channel-aftertouch`/`poly-aftertouch`/`note-expression`/...、`param-event`/`param-ramp`、`vst-note-expressions`、`midi-clip`/`midi-track`/`session`，以及 random/Euclid/scale/chord/voice-leading/swing/humanize 等作曲工具。构造器通过 `defmacro` 在展开时用 `syntax-span` 把调用点源位置传给核心值（Steel 0.8.3 的宏参数有理数字面量通过 `sanitize-args` 改写为 `(/ n d)`，避免其表达式转换缺陷）。

已解决的原审计问题：

1. **值对 Scheme 不透明** → Pattern/控制事件可通过普通列表协议任意读写与变换。
2. **层次颠倒** → 所有 Pattern 构造、变换与 `phrase` 小节校验已迁入 Scheme 标准库；核只保留 `%make-pattern` 数据协议。随机/Euclid/音阶/和弦/voice leading/swing/humanize 也全部是 prelude 中的普通 Scheme。
3. **事件词汇太窄** → Pattern 增加 CC、pitch bend、channel/poly aftertouch 与 VST3 note-expression；SF2 对压力事件给出忽略警告并拒绝 note-expression。
4. **参数是常量** → track/bus/所有内置效果/VST 源参数均有普通列表目标 + step/ramp 参数事件；reverb/chorus/limiter 也支持参数自动化。
5. **VST 范围受限** → VST3 乐器离线宿主（单/双声道）、preset/参数覆盖/参数自动化/transport/latency/tail、MIDI 通道与 note-expression、默认子进程隔离；仍无 CLAP、插件效果器与 GUI。
6. **诊断缺少源位置** → 构造器值带源位置 provenance，校验/资产/插件错误指向 `path:line:column` 并附带工程路径上下文。
7. **只能整首渲染** → 支持 `RenderRange` 与 `build/play --from/--duration` 局部窗口、`watch` 轮询重渲染与 `--once` 预览。

剩余限制：`rustysynth` 不支持 aftertouch（事件保留但被忽略并有警告）；SF2 不支持 VST3 note-expression；局部渲染为保证状态准确仍从帧 0 处理到窗口末尾，不做跳转/状态缓存；VST helper 崩溃会报错但不会自动重试；CLAP 后端、插件效果器、压缩器/侧链尚未实现。

## 4. 原语层目标设计

### 4.1 事件数据协议（Batch 1/4/5，已实现）

把 `Pattern` 暴露为普通 Scheme 数据的双向协议：

- 音符事件记录：普通四元列表 `(start duration pitch velocity)`，单位拍（精确有理数/整数/浮点），`pitch` 支持 MIDI 数字或音名符号，`velocity` 为 `1..=127`。
- 控制事件记录（Batch 4/7 扩展，不改变音符四元组）：
  - `(cc at controller value)`：`controller`、`value` 为 `0..=127` 整数；覆盖 sustain(64)、sostenuto(66)、soft(67)、legato(68)、expression(11)、modulation(1)、volume(7)、pan(10) 等全部 MIDI CC。
  - `(pitch-bend at amount)`：`amount` 为 `-1.0..=1.0` 归一化弯音，渲染时映射为 MIDI 14-bit `0..=16383`（中心 8192）；实际音程由音源/插件弯音范围决定。
  - `(channel-aftertouch at pressure)`：`pressure` 为 `0..=127` 整数。
  - `(poly-aftertouch at pitch pressure)`：`pitch` 为 MIDI 数字或音名符号（音名需加引号，如 `'c4`），`pressure` 为 `0..=127`。
  - `(note-expression at pitch kind value)`：VST3 per-note expression；`kind` 为标准符号（`'volume`、`'pan`、`'tuning`、`'vibrato`、`'expression`、`'brightness`）或自定义 type ID（`100000..=199999`），`value` 归一化 `0..=1`。
- 核原语：
  - `%make-pattern source events controls span` → `Pattern`（`span = #f` 时自动取 `max(note end, control at)`；`source` 是宏展开期捕获的 span）
  - `%pattern-events pattern` → 音符列表；`%pattern-controls pattern` → 整数标签原始控制列表；`%pattern-span pattern`
  - 校验原语：`%check-cc`、`%check-pitch-bend`、`%check-channel-aftertouch`、`%check-poly-aftertouch`、`%check-note-expression`；`%pitch-number` 规范化音高（供标准库的 scale/chord/voice-leading 使用）
- Prelude 标准库（普通 Scheme）：
  - `(note-event start duration pitch [velocity])`
  - `(pattern-events p)`、`(pattern-controls p)`（返回 `(cc ...)` / `(pitch-bend ...)` / `(channel-aftertouch ...)` / `(poly-aftertouch ...)` / `(note-expression ...)` 普通列表）、`(pattern-span p)`
  - `(pattern-from-events events [span])`、`(pattern-from-controls controls [span])`、`(pattern-with-controls pattern controls)`
  - `(controls . events)` → `Pattern -> Pattern`，把控制事件追加到 pattern-local 拍位置
  - `(cc at controller value)`、`(pitch-bend at amount)`、`(sustain at down?)`、`(expression at value)`、`(modulation at value)`、`(channel-volume at value)`、`(channel-pan at value)`、`(channel-aftertouch at pressure)`、`(poly-aftertouch at pitch pressure)`、`(note-expression at pitch kind value)`
  - Pattern 构造与变换：`note`、音名 voice、`silence`、`chord`、`bar`、`phrase`/`phrase-in`、`seq`/`par`、`repeat`、`transpose`、`stretch`、`velocity-ramp`、`echo`、`swing`、`humanize` 全在 Scheme 标准库实现，通过 `pattern-events`/`pattern-controls`/`pattern-span` 操作普通列表，再调用 `%make-pattern` 重建。

约定：

- 事件列表是**普通数据**，用 `map/filter/fold/递归/宏` 任意生成和变换；不需要新类型或 DSL。
- 用于 `seq`/`bar` 语义的 `span` 必须覆盖所有音符结束时间与控制事件时间（控制允许恰好在 `span`，便于在小节末尾写踏板抬起）；校验失败给出明确信息并有源位置。
- `seq`/`par`/`repeat`/`stretch`/`swing` 同时平移/缩放音符与控制事件（`swing` 按 pair 内位置移动）；`humanize` 只扰动音符的时间/力度；`transpose` 转调音符并同步移调 `poly-aftertouch`/`note-expression` 的 `pitch`；`velocity-ramp` 只作用于音符；`echo` 只复制音符（控制事件保持原时间）。
- 控制事件在 clip 中 `at <= length` 保留（`at == length` 用于结尾踏板抬起），`at > length` 丢弃并在 `check` 计数。
- raw 控制记录 tag：`0 cc`、`1 pitch-bend`、`2 channel-aftertouch`、`3 poly-aftertouch`、`4 note-expression`。

### 4.2 参数寻址与参数事件（Batch 2，已实现 MVP 范围）

普通数据表达参数变化，**不存在 `Signal` 类型**：

- 目标路径（普通列表），例如：
  - `(list 'track "lead" 'gain)`、`(list 'track "lead" 'pan)`
  - `(list 'bus "music-bus" 'gain)`、`(list 'bus "music-bus" 'pan)`
  - `(list 'track "lead" 'fx 0 'cutoff)`（效果节点参数按稳定参数名）
  - `(list 'track "lead" 'source 'param "Cutoff")`（VST 参数）
- 事件数据（按 session 拍时间轴）：
  - 阶跃：`(param-event at target value)`
  - 线性段：`(param-ramp start end target from to)`
- 时间变化曲线由普通 Scheme 代码生成（`map`、递归、闭包、宏）。
- 引擎职责：校验参数路径/取值范围；按拍→帧换算；在采样/控制块精度应用并平滑，避免 zipper noise。
- 已落地：
  - track/bus `gain`/`pan` 自动化（`(session tempo master-fx buses tracks [automation])`，事件为普通列表 `(param at target value)` / `(ramp start end target from to)`，引擎按样本平滑应用）；未知目标、越界值、重叠/重复事件在 `check`/渲染前校验。
  - 效果节点参数：目标为 `(list 'track "lead" 'fx 0 'cutoff)`、`(list 'bus "music-bus" 'fx 0 'gain-db)`、`(list 'master 'fx 0 'gain-db)`；按稳定参数名校验并应用；`check` 报未知 target/index/param、越界以及（若未来加入）不可自动化标志。
  - 当前可自动化参数（Batch 6 后全部内置效果参数均为 `automatable`）：
    - `lowpass` / `highpass`：`cutoff`、`q`
    - `bell` / `low-shelf` / `high-shelf`：`frequency`、`q`、`gain-db`
    - `gain`：`gain-db`
    - `saturate`：`drive`、`mix`
    - `delay`：`time`、`feedback`、`mix`
    - `reverb`：`room-size`、`decay`、`damping`、`mix`
    - `chorus`：`rate`、`depth`、`mix`
    - `limiter`：`attack`、`release`
  - 动态实现：filter/EQ 用 `FixedSvf`，gain/saturate/delay 逐样本应用 lane；reverb 使用 8-line Hadamard FDN（可变延迟/衰减/阻尼/干湿比），chorus 使用 4-tap 立体声 LFO 延迟线，limiter 使用联动 stereo peak follower + look-ahead 延迟（look-ahead 长度取 lane 中最大 attack，输出限幅到 ±1）。没有 lane 的静态路径仍走原 `fundsp` 节点。
  - 参数元数据（名称/范围/可自动化标志）只在 `music.rs::EffectParameterSpec` 定义一次：`AudioEffect::validate_parameters` 统一校验，Scheme 构造器与 `render/validate.rs` 的 `validate_effects` 复用同一规则；`src/effects.rs` 负责调度与共享上下文，`src/effects/` 下每个效果一个模块，同处实现静态构建与自动化动态 DSP。
- VST 参数通过 `(list 'track "lead" 'source 'param "Cutoff")` / `(list 'track "lead" 'source 'param 3)` 支持（值归一化 0..=1，按稳定 ID 寻址，名字必须唯一匹配）。
- 存储方式：`Session.automation: Vec<ParamEvent>`；`(session tempo master-fx buses tracks)` 写法保持兼容（默认空 automation）。

### 4.3 音源：SF2 + VST 宿主（Batch 3，已实现 MVP）

统一的 `SoundSource` 抽象，轨道只声明音源值：

- SF2：`(soundfont path bank program gain)`；支持音符与 CC（含 sustain/expression/modulation/volume/pan 等）、pitch bend 通道消息（Batch 4 已实现，详见 4.4）。
- VST3：`(vst path (vst-preset "...") (vst-param id-or-name value) ...)` 返回音源值；MVP 只做 VST3 乐器。
  - `vst-preset` 引用工程内 `.vstpreset`（标准 VST3 预设）或 `.json`（宿主预设封装），路径相对工程根目录；源码参数覆盖在预设之后应用，同一参数重复赋值（含 ID 与名字指向同一参数）会报错。
  - `(vst-parameters path)` 返回普通列表记录 `(id name unit min max default step-count automatable)`，值域为归一化 0..1；`id` 是稳定地址，名字是唯一匹配的便捷地址。
  - `(vst-note-expressions path)` 返回 `(type-id kind title short-title unit min max default step-count bipolar one-shot absolute)` 记录，kind 为标准符号或自定义 type ID；空列表表示插件未声明 `INoteExpressionController`。
- 宿主实现（`src/vst.rs` 门面与 `src/vst/`：host 加载/进程隔离/预设/参数、render 离线调度、params/expressions 元数据；后端适配层隔离 `vst3-host 0.12` 的 VST3 后端）：
  1. 加载与校验（存在性、MIDI 输入、单/双声道输出、参数、预设、note-expression 维度；`check` 报明确错误）
  2. 预设/状态文件引用（显式 `save_preset` API 可导出，不自动写回工程源码；不保证插件 bit-exact）
  3. 参数枚举/寻址（ID、名字、单位、范围、默认值、步进、可自动化和只读标记）
  4. MIDI 事件输入（Batch 4/7）：sample-accurate note-on/off（独立 NoteId 支持同音高重叠）、`ControlChange`、`PitchBend`、`ChannelAftertouch`、`PolyAftertouch`（均由 `send_midi_event_at` 按 block 内 sample offset 调度）；`note-expression` 由 `send_note_expression_at` 发送到同音高最近起奏且仍在发声的 NoteId；插件必须声明对应 note-expression 维度
  5. 参数事件输入：`set_parameter_at` 按 64 sample 控制间隔排队，支持 step/ramp 自动化与源码初始参数覆盖
  6. 离线 block 渲染（512 sample block，VST3 Offline 模式），按插件报告的 latency 延迟补偿；尾音按插件报告值预留（0 或无限 tail 使用保守默认，渲染末尾统一裁静音）
  7. 宿主 transport：session tempo、4/4 拍号、播放位置与 playing 状态
  8. 失败处理：API/处理失败带 track/block 上下文报错，非有限采样立即报错并指出声道与帧。默认启用进程隔离：`Vst3Backend` 请求 `vst3-host` 将插件加载到兄弟进程 `vst3-host-helper`（包内 `src/bin/vst3-host-helper.rs`，headless），硬崩溃不会杀死 `mujic`；`MUJIC_VST3_PROCESS_ISOLATION=0`/`in-process` 可切回进程内。隔离崩溃/超时会作为错误上报，当前不自动重试
- 设计边界：所有 `vst3-host` 类型封装在 `src/vst.rs` 与 `src/vst/`；无插件 GUI；`SoundSource::Vst`、`VstSource`、`VstParamRef` 是普通音乐值，插件状态不进入工程源码。CLAP 后端未实现；helper 只是 `vst3-host` 进程内 API 的协议桥，不包含第二套插件实现。

### 4.4 表达式/控制事件（Batch 4/7，已实现）

普通 Scheme 数据记录，与音符共享 Pattern 的拍时间轴、`seq`/`par`/`stretch`/`repeat`/`swing` 变换与 clip 放置：

- `(cc at controller value)`：任意 MIDI CC `0..=127`；`(sustain at down?)`、`(expression at value)`、`(modulation at value)`、`(channel-volume at value)`、`(channel-pan at value)` 是常用 CC 的清晰封装；踏板/expression 等全部走 CC64/11 等标准控制器。
- `(pitch-bend at amount)`：归一化 `-1..=1`，渲染时转为 MIDI 14-bit（中心 8192，LSB/MSB 拆分给 SF2；`PitchBend { value }` 给 VST3）；实际音程由插件或 SF2 弯音范围决定。
- `(channel-aftertouch at pressure)` 与 `(poly-aftertouch at pitch pressure)`：压力为 `0..=127`；poly 的 `pitch` 接受试音符号（建议加引号如 `'c4`，也可传 MIDI 数字）并在 `transpose` 时随音符移调。
- `(note-expression at pitch kind value)`：VST3 per-note expression；`kind` 为标准符号 `'volume`/`'pan`/`'tuning`/`'vibrato`/`'expression`/`'brightness` 或自定义 type ID `100000..=199999`，`value` 归一化 `0..=1`。目标为同音高、`start_frame <= frame < end_frame` 且最近起奏的音符。
- 附带方式：`(pipe pattern (controls (cc 0 64 127) ...))`、`(pattern-from-controls controls [span])` 或 `(pattern-with-controls pattern controls)`；`pattern-controls` 返回普通列表，可用 `map`/`filter` 变换。`pattern-controls` 返回的 note-expression kind 使用标准符号（自定义 ID 保持数字）。
- 时间语义：控制事件 `at` 必须在 `[0, span]`（`at == span` 便于小节末尾抬踏板）；clip 中 `at <= length` 保留，`at > length` 丢弃并计数。
- 同帧调度顺序：note-off(0) → CC/pitch bend/channel-aftertouch(1) → note-on(2) → poly-aftertouch/note-expression(3)，保证 channel-wide 控制在音符起奏前生效，而针对音符的压力/表达式在 note-on 之后；同一帧控制事件保持 pattern 顺序。
- 音源行为：
  - SF2/rustysynth：CC 与 pitch bend 广播给该轨道实际使用的全部 channel（重叠同音高音符会分散到多 channel，广播保证踏板/弯音作用于所有声部）；CC64 sustain 在轨道末尾仍按下时，渲染准备阶段会在最后音符/控制帧自动补 CC64=0，让音色释放并由尾音逻辑收尾。channel/poly aftertouch 仍转发 MIDI 状态字节，但 `rustysynth` 目前没有对应处理，`check` 会报告忽略警告；note-expression 在 SF2 轨道上会在 `check` 阶段明确报错。
  - VST3：通过 `send_midi_event_at` 发送 `MidiEvent::ControlChange`/`PitchBend`/`ChannelAftertouch`/`PolyAftertouch`；通过 `send_note_expression_at` 发送 note-expression；同样有末尾自动抬踏板的安全释放。note-expression 的维度必须出现在插件 `INoteExpressionController` 枚举结果中，且目标音符必须正在发声，否则 `check` 报错并列出可用维度。
- articulation 不新增核心事件类型：它因乐器而异，用普通 keyswitch 音符或 CC 在 Scheme 标准库/乐器模块里表达，符合“能用 Lisp 表达的就不进核心”。支持压力/note-expression 的 VST3 乐器可以直接使用这些控制事件；后触/note-expression 不替代 keyswitch 的通用性。
- 校验：CC 控制器与值、压力必须为 `0..=127` 整数；pitch bend 有限且在 `-1..=1`；poly/note-expression 音高在 `0..=127`；note-expression kind/value 合法；非法事件在构造期（`%check-*`）或 `check` 阶段报错并带源位置。

### 4.5 音频导入（Batch 1，已实现）

- 新增统一解码入口：WAV 走 `hound`，其他格式走 `symphonia`（MP3/M4A/AAC/FLAC/OGG），统一转 stereo f32 + `rubato` 重采样到工程采样率。
- 现有 `audio-clip` 字段保持不变：`(audio-clip at length path offset gain)`，秒制时间轴；`check` 校验存在/可解码/时长。
- MVP 不做 warp/切片/包络/采样器。

### 4.6 诊断与源位置（Batch 4，已实现）

- 公开构造器是 `defmacro`，在宏展开期用 `(syntax-span ...)` 捕获调用点 span 并写入 `Session`、`Track`、`Bus`、`MidiClip`、`AudioClip`、`SoundFontSource`、`VstSource` 等值；`scheme.rs` 求值后用 Steel engine 的 source 表解析为 `path:line:column`。
- `render/prepare.rs` 准备阶段的校验错误（未知总线/重复轨道/clip 重叠/非法音符或控制事件/参数自动化等）附带 `(at src/...:line:column)`；automation 交叉引用错误指向 `(session ...)` 调用点。
- 资产/插件/预设错误附带相对路径、解析后的绝对路径与工程根目录，并同时给出 track/clip 与 soundfont/vst 描述符定义位置。
- Scheme 求值期错误（`phrase` 小节错误、控制/参数事件字段错误、非法 pitch 等）由 Steel 错误渲染显示源文件行与片段；宏展开期有理数字面量（`1/2`）通过 prelude 的 `sanitize-args` 转为 `(/ n d)` 以绕开 Steel 0.8.3 的宏参数转换限制，同时保留各节点 span。
- 不引入隐藏状态或非 Lisp 工程格式：provenance 只是值上的可选源位置字段，不参与音频语义。

### 4.7 局部渲染与 watch（Batch 9，已实现）

- `render::RenderRange { start_seconds, duration_seconds }`：`render_range` / `render_range_to_wav` 输出局部窗口。为保证效果、持音与延迟状态准确，处理仍从帧 0 到窗口末尾（而不是从任意帧直接起播），但只分配/处理到窗口末尾并只返回 `[start, end)` 片段；时间跨越自然结尾时截断。无 duration 时从起点到自然结尾并按 session span/最后可闻采样裁尾；显式 duration 保留请求的可用片段长度。
- CLI：`mujic build [--from S] [--duration S]`、`mujic play [--from S] [--duration S]`（写入 `target/<包名>.preview.wav` 并打开系统播放器）、`mujic watch [--from S] [--duration S] [--interval-ms MS] [--once]`。
- `watch` 通过 `src/watch.rs` 轮询项目文件元数据快照（跳过 `target/`、`.git/`、`reference/`），检测新增/修改/删除后重新求值并渲染；出错时打印错误并继续等待修改；`--once` 渲染一次后退出，便于脚本和验证。不引入原生文件系统通知依赖，也不保持 Steel VM 状态。

### 4.8 作曲标准库扩展（Batch 8，已实现）

全部是 `src/prelude.scm` 中的纯 Scheme 函数，不新增核心原语（仅新增 `%pitch-number` 供音高解析复用）：

- 随机/概率：`(rng seed)`、`(rng-next state)` → `(value next-state)`、`(random-float seed index)`、`(random-int seed index bound)`、`(random-choice seed index items)`、`(chance seed index probability)`（别名 `probability`）、`(random-sequence seed count)`。固定种子得到确定结果；无全局随机状态。LCG 在 32-bit 状态上计算，混合/索引组合适合确定性扰动和测试。
- Euclid：`(euclid hits steps)` 返回布尔列表（Bjorklund 分组，旋转到第 0 步为 onset），`(euclid-indices hits steps)` 返回 onset 下标，`(euclid-notes hits steps step-beats pitch [velocity])` 返回 Pattern；验证 `0 <= hits <= steps`。
- 音阶/和弦：`(scale-pitches root 'major [octaves])`、`(chord-pitches root 'major7)`、`(scale-notes ...)`、`(chord-notes ...)`、`(pitch-number pitch)`；包含常用大/小调、教会调式、五声/布鲁斯/半音/全音音阶与常见三/七/九和弦表。
- 声部进行：`(voice-lead from to [low high])` 将目标和弦按最小移动放入八度位置（默认 MIDI 48..84）；`(voice-leading chords [low high])` 对和弦序列逐级应用。
- 律动：`(swing amount [pair-beats])` 将每个 pair 第二半拍的音符/控制事件移动到 `pair/2 + amount * pair/2`（默认 pair=1 拍；0 为直拍，1/3 为三连音 swing，1/2 为附点），并在需要时扩展 span；`(humanize seed timing velocity)` 用显式 seed 对每个音符加入有界时间/力度抖动，不改控制事件。

## 5. 实施批次

| 批次 | 内容 | 状态 |
| --- | --- | --- |
| Batch 1 | 本文档；Pattern 事件读写原语 + prelude 封装；音频多格式直接导入；测试 | 本次完成 |
| Batch 2 | 参数目标路径 + 参数事件数据模型 + track/bus gain/pan 自动化 + 效果节点参数（filters/EQ/gain/saturate/delay）+ 测试 | 本次完成 |
| Batch 3 | VST3 宿主后端 + `SoundSource::Vst` + 音符/参数事件/transport/离线渲染/延迟尾音 | 本次完成（MVP，见 4.3） |
| Batch 4 | 表达式/控制事件（CC/踏板/pitch bend/articulation）贯通 SF2/VST + 源位置诊断 | 本次完成（articulation 由音符/CC 表达，见 4.4/4.6） |
| Batch 5 | 把 `transpose/stretch/velocity-ramp/echo/phrase` 等迁为标准库，核收缩为数据/渲染原语 | 本次完成 |
| Batch 6 | reverb/chorus/limiter 参数自动化（动态 DSP 实现）与效果自动化测试 | 本次完成 |
| Batch 7 | channel/poly aftertouch 与 VST3 note expression 贯通事件协议、SF2/VST3、发现原语与测试 | 本次完成（SF2 压力事件有忽略警告） |
| Batch 8 | Scheme 标准库扩展：随机/种子、Euclid、音阶/和弦、voice leading、swing/humanize | 本次完成 |
| Batch 9 | 局部渲染 `RenderRange`、`build/play --from/--duration`、`watch` 轮询与 `--once` | 本次完成 |
| Batch 10 | VST3 子进程隔离 helper（默认启用，可切回进程内）与真实 Massive 验证 | 本次完成（CLAP 未实现） |

## 6. 明确拒绝的设计

- `Signal` / `t -> value` / FRP 类型或依赖追踪系统。
- 字符串 mini-notation、参数 DSL、独立求值器、隐式全局状态。
- 为了 DAW 功能对等而进入核心的 GUI/插件商店/录制/comping 抽象。
- 内置合成器/采样器（MVP 由 SF2/VST/音频导入承担）。
