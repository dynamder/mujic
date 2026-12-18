;; 小动机库：只放可复用的短动机（1 小节、半小节或一条 2 小节延音）。
;; 段落级编排在 sections.scm，左右手总谱在 score.scm。
;;
;; 记谱全是可执行 S-expression：`(b4 3/4)` 是 B4 持续 3/4 拍，第三参可选力度（默认 90）；
;; `bar` 把动机分组并校验每小节恰好 4 拍。单位：拍，1/4 = 十六分音符。

(provide
  ;; 右手动机
  theme-bar hold-bar whole-fs4-bar bridge-bar turn-bar
  swell-run ebb-run ripple-bar tied-b4
  long-cs5-bar rest-d4-bar tied-d4
  ;; 左手动机（全部是一小节八分音符分解和弦）
  bass-b bass-d bass-a-close bass-e
  bass-a-bridge bass-g-bridge bass-e-major
  bass-fs-a-e bass-fs-a-d bass-fs-a-cs
  bass-g-step bass-g-step-down)

;; ---------------------------------------------------------------------------
;; 右手：主题动机、长音动机与快速波浪
;; ---------------------------------------------------------------------------

;; 主题动机：附点八分 + 十六分的四组波浪（小节 1、5、9）。
(define theme-bar
  (bar (b4 3/4) (cs5 1/4) (a4 3/4) (b4 1/4)
       (gs4 3/4) (a4 1/4) (fs4 3/4) (e4 1/4)))

;; 长音动机：F#4 延音合并为 15/4 拍，末尾 E4 十六分（小节 2、3、6、7、10）。
(define hold-bar
  (bar (fs4 15/4) (e4 1/4)))

;; 整小节 F#4（小节 4、11）。
(define whole-fs4-bar
  (bar (fs4 4)))

;; 桥接动机：D4–C#4 两个十六分下行到长音 B3（小节 8）。
(define bridge-bar
  (bar (d4 1/4) (cs4 1/4) (b3 7/2)))

;; 转折动机：G#4 四分重复后接四个十六分上行回旋（小节 12）。
(define turn-bar
  (bar (gs4 1) (gs4 1) (gs4 1/4) (a4 1/4) (b4 1/4) (a4 1/4) (gs4 1)))

;; 快速十六分波浪：G#4/A4 交替，两拍渐强 + 两拍渐弱（小节 13、14、21）。
(define swell-run
  (pipe (seq (gs4 1/4) (a4 1/4))
        (repeat 4)
        (velocity-ramp 55 100)))

(define ebb-run
  (pipe (seq (gs4 1/4) (a4 1/4))
        (repeat 4)
        (velocity-ramp 100 55)))

(define ripple-bar
  (bar swell-run ebb-run))

;; 跨小节延音：第 15–16 小节 B4 = 全音符 + 附点二分 + 附点八分，最后十六分重新起音。
(define tied-b4
  (seq (b4 31/4) (b4 1/4)))

;; 第 17–18 小节右手：C#5 全音符；一拍休止后进入 D4 附点二分。
(define long-cs5-bar
  (bar (cs5 4)))

(define rest-d4-bar
  (bar (silence 1) (d4 3)))

;; 第 19–20 小节：D4 全音符 + 全音符延音。
(define tied-d4
  (d4 8))

;; ---------------------------------------------------------------------------
;; 左手：一小节八分音符分解和弦；第三参 110 表示谱面的重音 `>`
;; ---------------------------------------------------------------------------

(define bass-b
  (bar (b2 1/2) (d3 1/2) (fs3 1/2) (d3 1/2)
       (b2 1/2) (d3 1/2) (fs3 1/2) (d3 1/2)))

(define bass-d
  (bar (d3 1/2) (fs3 1/2) (b3 1/2 110) (fs3 1/2)
       (d3 1/2) (fs3 1/2) (a3 1/2 110) (fs3 1/2)))

;; 第 3 小节：只在第 7 个八分音符上重音。
(define bass-a-close
  (bar (a2 1/2) (cs3 1/2) (fs3 1/2) (cs3 1/2)
       (a2 1/2) (cs3 1/2) (fs3 1/2 110) (cs3 1/2)))

(define bass-e
  (bar (e2 1/2) (d3 1/2) (b3 1/2 110) (d3 1/2)
       (e2 1/2) (e3 1/2) (d3 1/2) (cs3 1/2)))

;; 第 7、11 小节：第 4、7 个八分音符重音。
(define bass-a-bridge
  (bar (a2 1/2) (cs3 1/2) (fs3 1/2) (b3 1/2 110)
       (cs3 1/2) (fs3 1/2) (a3 1/2 110) (cs3 1/2)))

(define bass-g-bridge
  (bar (g2 1/2) (b2 1/2) (d3 1/2) (a3 1/2 110)
       (e3 1/2) (fs3 1/2) (d3 1/2) (cs3 1/2)))

;; 第 12 小节：E 大三和弦分解。
(define bass-e-major
  (bar (e3 1/2) (gs3 1/2) (b3 1/2) (gs3 1/2)
       (e3 1/2) (gs3 1/2) (b3 1/2) (gs3 1/2)))

;; 第 13、17、21 小节左手：高音 E4 / C#4 带重音。
(define bass-fs-a-e
  (bar (fs3 1/2) (a3 1/2) (e4 1/2 110) (a3 1/2)
       (fs3 1/2) (a3 1/2) (cs4 1/2 110) (a3 1/2)))

;; 第 14 小节左手：高音换成 D4 / B3。
(define bass-fs-a-d
  (bar (fs3 1/2) (a3 1/2) (d4 1/2 110) (a3 1/2)
       (fs3 1/2) (a3 1/2) (b3 1/2 110) (a3 1/2)))

;; 第 18 小节左手：高音 C#4 / B3 带重音。
(define bass-fs-a-cs
  (bar (fs3 1/2) (a3 1/2) (cs4 1/2 110) (a3 1/2)
       (fs3 1/2) (a3 1/2) (b3 1/2 110) (a3 1/2)))

;; 第 15–16、19–20 小节左手：G 音型上行与下行回应。
(define bass-g-step
  (bar (g3 1/2) (a3 1/2) (b3 1/2) (a3 1/2)
       (g3 1/2) (b3 1/2) (a3 1/2) (b3 1/2)))

(define bass-g-step-down
  (bar (g3 1/2) (a3 1/2) (b3 1/2) (g3 1/2)
       (e3 1/2) (g3 1/2) (b3 1/2) (g3 1/2)))
