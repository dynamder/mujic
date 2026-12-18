(provide synth-bass)

;; GM program 38 = Synth Bass 1；和 soft-piano 共用同一个 SoundFont 文件。
(define (synth-bass)
  (soundfont "assets/soundfonts/florestan-subset.sf2" 0 38 2.0))
