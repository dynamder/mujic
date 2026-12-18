;; 参数自动化：全部是普通列表数据 `(param-ramp start end target from to)`，
;; 由 Scheme 函数生成，Session 的第五个参数接收它们。
(provide song-automation)

;; 把每小节一个目标值展开成以小节中心为锚点的平滑包络：
;; 第 b 小节中心拍位 = 4*b + 2，相邻中心之间线性过渡，首尾各留半小节恒定值。
(define (centered-bar-segments values)
  (cons
   (list 0 2 (car values) (car values))
   (let loop ([index 0] [remaining values] [segments (list)])
     (cond
       ((null? remaining) (reverse segments))
       ((null? (cdr remaining))
        (reverse
         (cons (list (+ (* index 4) 2) (* (+ index 1) 4)
                     (car remaining) (car remaining))
               segments)))
       (else
        (loop (+ index 1) (cdr remaining)
              (cons (list (+ (* index 4) 2) (+ (* (+ index 1) 4) 2)
                          (car remaining) (cadr remaining))
                    segments)))))))

(define (ramps-for target segments)
  (map (lambda (segment)
         (param-ramp (car segment) (cadr segment) target
                     (caddr segment) (cadddr segment)))
       segments))

;; 电平骑乘：按参考录音开头 21 小节的逐小节能量，让 bus 增益在小节中心平滑跟随。
;; 这是母带/混音层面的动态校准，与谱面记谱和演奏层 expression 相互独立。
(define bus-gain-plan
  (centered-bar-segments
   (list 0.670 0.863 0.883 1.234 0.709 0.806 1.051
         0.486 0.734 0.873 0.969 0.760 1.003 1.125
         1.955 1.417 1.353 0.702 0.788 1.644 0.991)))

;; 轨道插入链第 9 个节点是 lowpass（0 起下标 8，静态值 570 Hz）。
;; 用很轻的 cutoff 呼吸让段落明暗有一点变化：A 段逐渐收暗，B/C 段开头再打开。
(define cutoff-plan
  (list
    (list 0 16 586.0 576.0)
    (list 16 32 576.0 568.0)
    (list 32 48 568.0 560.0)
    (list 48 64 558.0 568.0)
    (list 64 66 568.0 568.0)
    (list 66 84 568.0 560.0)))

(define song-automation
  (append
   (ramps-for (list 'bus "music-bus" 'gain) bus-gain-plan)
   (ramps-for (list 'track "piano-right" 'fx 8 'cutoff) cutoff-plan)
   (ramps-for (list 'track "piano-left" 'fx 8 'cutoff) cutoff-plan)))
