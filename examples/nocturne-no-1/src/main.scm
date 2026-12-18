(require "lib.scm")

;; 入口：只构建 session 值。真正写 WAV 是 `mujic build` 的职责。
(define (main)
  song-session)
