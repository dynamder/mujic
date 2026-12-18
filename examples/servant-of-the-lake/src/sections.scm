;; 段落编排：用 motifs.scm 里的短动机拼出左右手的段落 Pattern。
;; A1（1–4）、A2（5–8）、A3（9–12）是主题的三次陈述；B（13–16）是快速波浪与
;; 跨小节长音；C（17–21）是尾声与再现。
(provide
  right-a1 right-a2 right-a3 right-b right-c
  left-a1 left-a2 left-a3 left-b left-c)

(require "motifs.scm")

;; 右手 ---------------------------------------------------------------

(define right-a1
  (phrase theme-bar hold-bar hold-bar whole-fs4-bar))

(define right-a2
  (phrase theme-bar hold-bar hold-bar bridge-bar))

(define right-a3
  (phrase theme-bar hold-bar whole-fs4-bar turn-bar))

(define right-b
  (phrase ripple-bar ripple-bar tied-b4))

(define right-c
  (phrase long-cs5-bar rest-d4-bar tied-d4 ripple-bar))

;; 左手 ---------------------------------------------------------------

(define left-a1
  (phrase bass-b bass-d bass-a-close bass-e))

(define left-a2
  (phrase bass-b bass-d bass-a-bridge bass-g-bridge))

(define left-a3
  (phrase bass-b bass-d bass-a-bridge bass-e-major))

(define left-b
  (phrase bass-fs-a-e bass-fs-a-d bass-g-step bass-g-step-down))

(define left-c
  (phrase bass-fs-a-e bass-fs-a-cs bass-g-step bass-g-step-down bass-fs-a-e))
