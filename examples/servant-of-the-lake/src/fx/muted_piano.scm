(provide muted-piano)

;; 轨道音色链（重制版）：按参考录音重新校准的“毛毡/闷钢琴 + 低频房间”。
;; 低切 → 低频架 + 90 Hz 钟形补厚度 → 200/400/800 Hz 塑形 →
;; tanh 软饱和（在低通前，谐波再被低通收掉）→ 低通 + 高架收掉 4 kHz 以上 →
;; 1.5–3 kHz 轻提保持按键细节 → 立体声合唱展开。
(define (muted-piano chain)
  (pipe chain
        (audio-highpass 82.0 0.7)
        (audio-low-shelf 70.0 0.7 6.5)
        (audio-low-shelf 130.0 0.7 13.7)
        (audio-bell 90.0 1.2 11.5)
        (audio-bell 200.0 0.8 5.0)
        (audio-bell 400.0 1.2 -6.3)
        (audio-bell 800.0 1.2 -2.3)
        (audio-saturate 2.40 0.38)
        (audio-lowpass 570.0 0.7)
        (audio-high-shelf 4500.0 0.7 -10.0)
        (audio-bell 1500.0 1.0 6.0)
        (audio-bell 3000.0 1.0 2.2)
        (audio-chorus 0.22 0.004 0.38)))
