(provide muted-piano)

;; 音色链（track insert）：按对齐后的参考钢琴录音开头节选校准。
;; 参考特征：频谱重心 ~296 Hz、85% 能量在 ~445 Hz 以下、63–125 Hz 很厚、
;; 立体声很宽（corr ~0.45, side/mid ~-4.2 dB），是“毛毡/闷钢琴 + 低频房间”的暗色音色：
;;   低切 → 低频架 + 90 Hz 钟形补厚度 → 250–500 Hz / 800 Hz 轻收 →
;;   tanh 软饱和（在滤波前，谐波再被低通收掉）→ 单级低通 + 高架收掉 4 kHz 以上 →
;;   1.5–3 kHz 轻提保持一点按键细节 → 立体声合唱。
(define (muted-piano chain)
  (pipe chain
        (audio-highpass 55.0 0.7)
        (audio-low-shelf 70.0 0.7 3.5)
        (audio-low-shelf 130.0 0.7 12.0)
        (audio-bell 90.0 1.2 11.5)
        (audio-bell 200.0 0.8 0.5)
        (audio-bell 400.0 1.2 -3.5)
        (audio-bell 800.0 1.2 -1.5)
        (audio-saturate 2.4 0.38)
        (audio-lowpass 650.0 0.7)
        (audio-high-shelf 4500.0 0.7 -10.0)
        (audio-bell 1500.0 1.0 2.0)
        (audio-bell 3000.0 1.0 2.0)
        (audio-chorus 0.22 0.004 0.38)))
