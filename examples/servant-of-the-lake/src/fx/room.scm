(provide room)

;; 空间链（bus insert）：原声带里的钢琴有亲密但带房间/大厅残响的氛围。
;; 这里返回一个效果函数（高阶函数）：`(room 0.28)` 是 `Fx -> Fx`，
;; 用 `(pipe (fx) (room 0.28))` 组合。参数 wet 是混响湿声比例。
(define (room wet)
  (lambda (chain)
    (pipe chain
          (audio-reverb 20.0 2.8 0.55 wet))))
