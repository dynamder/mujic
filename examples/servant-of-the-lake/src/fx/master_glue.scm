(provide master-glue)

;; 主总线链（重制版）：次声清理 → 低频轻微加厚 → 提升后 look-ahead 限幅再回补衰减。
;; 驱动/回补量按重制后的参考节选（peak -10.5 dBFS / RMS -25.1 dBFS / crest 14.6 dB）校准；
;; 链本身仍是 `Fx -> Fx` 函数。
(define (master-glue chain)
  (pipe chain
        (audio-highpass 28.0 0.7)
        (audio-low-shelf 90.0 0.7 0.5)
        (audio-gain 12.10)
        (audio-limiter 0.005 0.12)
        (audio-gain -9.75)))
