(provide theme bassline)

;; MIDI 记谱（单位：拍，4/4 每小节 4 拍）：
;;   音名在 prelude 里就是 Scheme voice：`(e4 1/2)` = E4 半拍，`(c5 1)` = C5 一拍，
;;   `(e4 1/2 100)` 第三个数是力度（默认 90）。
;;   和弦也是 voice：`((chord c4 e4 g4) 2)` = 三个音同时起奏、各持续两拍。
;;   休止：`(silence 1/2)`；`bar` 把事件分成小节，`phrase` 校验每个小节恰好 4 拍
;;   （3/4 用 `(phrase-in 3 ...)`）。
(define theme
  (phrase
    (bar (e4 1/2) (a4 1/2) (c5 1) (b4 1/2) (a4 1/2) (e4 1))
    (bar (f4 1/2) (a4 1/2) (c5 1) (b4 1/2) (a4 1/2) (f4 1))
    (bar (e4 1/2) (g4 1/2) (c5 1) (b4 1/2) (g4 1/2) (e4 1))
    (bar (d4 1/2) (g4 1/2) (b4 1) (a4 1/2) (g4 1/2) (d4 1))))

;; 低音线：同样四小节，和主题共用同一套和弦。
(define bassline
  (phrase
    (bar (a2 3/2) (a2 1/2) (e3 1) (a2 1))
    (bar (f2 3/2) (f2 1/2) (c3 1) (f2 1))
    (bar (c3 3/2) (c3 1/2) (g3 1) (c3 1))
    (bar (g2 3/2) (g2 1/2) (d3 1) (g2 1))))
