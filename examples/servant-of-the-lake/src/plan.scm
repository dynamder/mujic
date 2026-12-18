(provide song-session)
(require "tracks/piano.scm"
         "fx/room.scm"
         "fx/master_glue.scm"
         "automation.scm")

;; 两条钢琴轨道汇入 music-bus；总线只做空间链，参数化效果函数 `(room 0.35)` 组合进去。
;; 总线增益由 automation.scm 的 `bus-gain-plan` 在小节中心平滑骑乘。
(define music-bus
  (bus 'music-bus
       'master
       (pipe (fx) (room 0.35))
       0.98
       0.0))

;; session: tempo, master 效果链, 用户总线列表, 轨道列表, 参数自动化。
(define song-session
  (session 90
           (pipe (fx) master-glue)
           (list music-bus)
           piano-tracks
           song-automation))
