(provide master-glue)

;; 主总线链：次声清理 → 低频轻微加厚 → 用“提升 + look-ahead 限幅 + 回补衰减”的
;; 方式压缩峰值，让成品响度/峰值关系接近参考录音（参考约 peak -10.5 dBFS /
;; RMS -25.1 dBFS / crest 14.6 dB）。链本身仍是 `Fx -> Fx` 函数。
(define (master-glue chain)
  (pipe chain
        (audio-highpass 28.0 0.7)
        (audio-low-shelf 90.0 0.7 0.5)
        (audio-gain 12.0)
        (audio-limiter 0.005 0.12)
        (audio-gain -10.5)))
