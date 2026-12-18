(provide soft-piano)

;; 乐器模块：返回一个 SoundFont 音源描述。
;; (soundfont path bank program gain)
;;   path:    相对工程根目录的 .sf2 文件
;;   bank:    0..128（128 为鼓组 bank）
;;   program: 0..127（GM 音色号）
;;   gain:    SoundFont 合成器输出增益 0..2
(define (soft-piano)
  (soundfont "assets/soundfonts/florestan-subset.sf2" 0 2 2.0))
