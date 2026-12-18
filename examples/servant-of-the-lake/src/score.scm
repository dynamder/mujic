;; 总谱：把 sections.scm 的段落顺序排成左右手两条完整 Pattern。
;; 21 小节 = 4 + 4 + 4 + 4 + 5 = 84 拍，在 90 BPM 下是 56 秒。
(provide right-hand left-hand)

(require "sections.scm")

(define right-hand
  (seq right-a1 right-a2 right-a3 right-b right-c))

(define left-hand
  (seq left-a1 left-a2 left-a3 left-b left-c))
