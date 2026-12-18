(provide song-session)
(require "tracks/piano.scm"
         "fx/room.scm"
         "fx/master_glue.scm")

;; 两条钢琴轨道汇入 music-bus；总线只做空间链，参数化效果函数 `(room 0.30)` 组合进去。
(define music-bus
  (bus 'music-bus
       'master
       (pipe (fx) (room 0.35))
       0.98
       0.0))

;; session: tempo, master 效果链, 用户总线列表, 轨道列表。
(define song-session
  (session 90
           (pipe (fx) master-glue)
           (list music-bus)
           piano-tracks))
