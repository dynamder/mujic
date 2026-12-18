(provide song-session)
(require "tracks/lead.scm"
         "tracks/bass.scm")

;; 总线：两条轨道都挂到 music-bus，再汇入 master。
;; 总线上可以放音频效果器（这里用 fundsp 混响），最后再经过 master 效果链。
(define music-bus
  (bus 'music-bus
       'master
       (pipe (fx) (audio-reverb 16.0 1.8 0.5 0.16))
       0.95
       0.0))

;; session: tempo, master 效果链, 用户总线列表, 轨道列表。
(define song-session
  (session 96
           (pipe (fx) (audio-highpass 25.0 0.7))
           (list music-bus)
           (list lead-track bass-track)))
