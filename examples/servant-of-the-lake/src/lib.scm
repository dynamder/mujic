;; 可复用的作品定义：tests、examples 和其他工程可以从这里取用动机、段落、总谱、效果与编排。
(provide
  ;; 短动机
  theme-bar hold-bar ripple-bar tied-b4 bass-b
  ;; 段落
  right-a1 right-a2 right-a3 right-b right-c
  left-a1 left-a2 left-a3 left-b left-c
  ;; 总谱、演奏层、效果函数与编排
  right-hand left-hand
  left-expression-controls right-expression-controls
  pedal-for-bars humanize-score layer-controls
  right-track left-track piano-tracks
  muted-piano room master-glue song-automation song-session)
(require "motifs.scm"
         "sections.scm"
         "score.scm"
         "performance.scm"
         "fx/muted_piano.scm"
         "fx/room.scm"
         "fx/master_glue.scm"
         "tracks/piano.scm"
         "automation.scm"
         "plan.scm")
