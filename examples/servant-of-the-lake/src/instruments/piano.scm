(provide piano)

;; 钢琴音源：Florestan 子集 SoundFont 的 bank 0 / program 2 "Piano"。
;; 这是 MIDI 轨道唯一的音源模块；替换 `.sf2` 或 program 即可换音色。
(define (piano)
  (soundfont "assets/soundfonts/florestan-subset.sf2" 0 2 2.0))
