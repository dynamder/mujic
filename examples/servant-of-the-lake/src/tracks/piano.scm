(provide right-clips left-clips right-track left-track piano-tracks)
(require "../score.scm"
         "../instruments/piano.scm"
         "../fx/muted_piano.scm")

;; 一架钢琴拆成左右手两条轨道，挂到同一个 bus。这样既能让低音区偏左、高音区偏右
;; （比单声道 SoundFont 更接近真实钢琴录音的立体声像），也能分别控制两只手的电平。
;; 两条轨道共用同一条音色链 `muted-piano`，最后在 music-bus 上统一加空间混响。
(define right-clips
  (list (midi-clip 0 (bars 21) right-hand)))

(define left-clips
  (list (midi-clip 0 (bars 21) left-hand)))

(define (piano-voice name clips gain pan)
  (midi-track name
              (piano)
              clips
              'music-bus
              (pipe (fx) muted-piano)         ; 效果链 = 函数组合 Fx -> Fx
              gain                            ; gain 0..2，留出饱和/混响余量
              pan))

(define right-track
  (piano-voice 'piano-right right-clips 2.0 0.70))

(define left-track
  (piano-voice 'piano-left left-clips 0.58 -0.70))

(define piano-tracks
  (list right-track left-track))
