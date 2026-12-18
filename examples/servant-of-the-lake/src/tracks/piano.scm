(provide right-clips left-clips right-track left-track piano-tracks)
(require "../score.scm"
         "../performance.scm"
         "../instruments/piano.scm"
         "../fx/muted_piano.scm")

;; 一架钢琴拆成左右手两条轨道，挂到同一个 bus。这样既能让低音区偏左、高音区偏右
;; （比单声道 SoundFont 更接近真实钢琴录音的立体声像），也能分别控制两只手的电平。
;; 两条轨道共用同一条音色链 `muted-piano`，最后在 music-bus 上统一加空间混响。
;; 演奏层：先给音符加确定性的微小时值/力度扰动，再附加踏板与 expression 曲线。
;; 左右手使用不同 seed；timing 1/160 拍 ≈ 4 ms，velocity 抖动 ±2；
;; 左手额外的电平骑乘（expression + bus gain 自动化）由 performance.scm / automation.scm 负责。
(define all-bars
  (list 0 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20))

;; 右手快速十六分小节（13、14、21，下标 12、13、20）不踩踏板，避免颗粒糊成一片。
(define right-pedal-bars
  (list 0 1 2 3 4 5 6 7 8 9 10 11 14 15 16 17 18 19))

(define performed-right
  (layer-controls (humanize-score right-hand 1701 1/160 2)
                  (append right-expression-controls
                          (pedal-for-bars right-pedal-bars))))

(define performed-left
  (layer-controls (humanize-score left-hand 2701 1/160 2)
                  (append left-expression-controls
                          (pedal-for-bars all-bars))))

(define right-clips
  (list (midi-clip 0 (bars 21) performed-right)))

(define left-clips
  (list (midi-clip 0 (bars 21) performed-left)))

(define (piano-voice name clips gain pan)
  (midi-track name
              (piano)
              clips
              'music-bus
              (pipe (fx) muted-piano)         ; 效果链 = 函数组合 Fx -> Fx
              gain                            ; gain 0..2，留出饱和/混响余量
              pan))

;; 右手旋律略高、偏右；左手分解和弦压低并偏左，增益按参考声场左右平衡校准。
(define right-track
  (piano-voice 'piano-right right-clips 2.0 0.70))

(define left-track
  (piano-voice 'piano-left left-clips 0.367 -0.70))

(define piano-tracks
  (list right-track left-track))
