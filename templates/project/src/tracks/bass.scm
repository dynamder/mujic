(provide bass-track)
(require "../motifs.scm"
         "../instruments/synth_bass.scm")

;; 低音轨道：第 1~4 小节完整低音线；第 5~6 小节重复前两小节。
;; 第二个 clip 的长度是 `(bars 2)` = 8 拍，超出边界的音符会在第 8 拍被截断（release 尾音仍可继续）。
(define bass-clips
  (list
    (midi-clip 0 (bars 4) bassline)
    (midi-clip (bars 4) (bars 2) bassline)))

(define bass-track
  (midi-track 'bass
              (synth-bass)
              bass-clips
              'music-bus
              '()
              1.8
              -0.05))
