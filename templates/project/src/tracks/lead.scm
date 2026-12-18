(provide lead-track)
(require "../motifs.scm"
         "../instruments/soft_piano.scm")

;; MIDI 轨道的时间单位是拍/小节：`(bars 4)` 在 4/4 中等于 16 拍。
;; clip 1：第 1~4 小节完整主题；clip 2：第 5~6 小节，高八度再现主题前两小节。
(define lead-clips
  (list
    (midi-clip 0 (bars 4) theme)
    (midi-clip (bars 4) (bars 2) (pipe theme (transpose 12)))))

(define lead-track
  (midi-track 'lead
              (soft-piano)
              lead-clips
              'music-bus
              (pipe (fx) (audio-delay 0.469 0.30 0.18)) ; 轨道插入效果：96 BPM 下 3/4 拍
              1.8
              0.08))
