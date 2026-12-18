;; 演奏层：把谱面（score.scm 的纯音符）变成一次有呼吸的钢琴演奏。
;;
;; 全部是普通 Scheme 数据变换：
;; - `humanize` 给音符加入确定性的时间/力度微扰（只动音符，不动控制事件）；
;; - `cc-ramp-segment` 把线性包络展开成普通 CC 事件列表；
;; - 踏板与 expression 曲线作为普通控制事件附加到 Pattern 上。
(provide left-expression-controls right-expression-controls humanize-score layer-controls pedal-for-bars)

(define score-beats 84)

;; 把分段线性包络展开成 CC 事件：每 `step` 拍一个采样点，含首尾。
(define (cc-ramp-segment controller start end from to step)
  (let* ([count (max 1 (round-positive (/ (- end start) step)))])
    (let loop ([index 0] [events (list)])
      (if (> index count)
          (reverse events)
          (let* ([at (+ start (* index step))]
                 [fraction (/ index count)]
                 [value (round-positive
                         (+ from (* fraction (- to from))))])
            (loop (+ index 1)
                  (cons (cc at controller (max 0 (min 127 value))) events)))))))

(define (cc-envelope controller segments step)
  (let loop ([remaining segments] [events (list)])
    (if (null? remaining)
        (reverse events)
        (let* ([segment (car remaining)]
               [ramp (cc-ramp-segment controller
                                      (car segment)
                                      (cadr segment)
                                      (caddr segment)
                                      (cadddr segment)
                                      step)])
          (loop (cdr remaining) (append (reverse ramp) events))))))

;; 把每小节一个目标值展开成平滑的小节级包络（相邻小节线性过渡）。
(define (bar-segments values)
  (let loop ([bar 0] [remaining values] [segments (list)])
    (if (null? remaining)
        (reverse segments)
        (let ([value (car remaining)]
              [next (if (null? (cdr remaining))
                        (car remaining)
                        (cadr remaining))])
          (loop (+ bar 1) (cdr remaining)
                (cons (list (* bar 4) (* (+ bar 1) 4) value next) segments))))))

;; 左手 expression 计划：低音区/厚织体的 A 段略收，让高音区的 B、C 长音浮出来；
;; 这是针对参考录音动态范围（约 5.5 dB）做的声部电平骑乘。
(define left-expression-plan
  (bar-segments
   (list 107 125 110 113 107 125 116 105 113 126 118
         127 127 127 127 127 127 127 127 127 127)))

(define left-expression-controls
  (cc-envelope 11 left-expression-plan 1/4))

;; 右手 expression 计划：段落呼吸与谱面三处发夹线（A1/A2/A3 逐段打开 →
;; B 段快速音型内渐强渐弱 → C 段收束并在第 21 小节回光）。
(define right-expression-plan
  (list
    (list 0 16 122 126)      ; A1 亲密、偏暗
    (list 16 32 124 127)     ; A2 稍微打开
    (list 32 48 125 127)     ; A3 推向 B
    (list 48 50 121 127)     ; 第 13 小节 <
    (list 50 52 127 118)     ; 第 13 小节 >
    (list 52 54 121 127)     ; 第 14 小节 <
    (list 54 56 127 118)     ; 第 14 小节 >
    (list 56 64 120 126)     ; 长音延留
    (list 64 78 122 127)     ; C 段回声
    (list 78 80 126 127)
    (list 80 82 121 127)     ; 第 21 小节 <
    (list 82 84 127 118)))   ; 第 21 小节 >

(define right-expression-controls
  (cc-envelope 11 right-expression-plan 1/4))

;; 踏板：每小节换一次踏板（legato 换踏板）。
;; 小节线处先抬踏板让旧和声释放，新和声起音后再踩下，声音连贯但不糊成一团；
;; `bars` 是启用踏板的小节下标列表（0 起），每小节结束都会抬踏板。
(define (bar-listed? bar bars)
  (cond
    ((null? bars) #f)
    ((= bar (car bars)) #t)
    ((< (car bars) bar) (bar-listed? bar (cdr bars)))
    (else #f)))

(define (pedal-for-bars bars)
  (let loop ([bar 0] [events (list)])
    (if (>= bar 21)
        (reverse events)
        (if (bar-listed? bar bars)
            (loop (+ bar 1)
                  (cons (sustain (+ (* bar 4) 4) #f)
                        (cons (sustain (+ (* bar 4) 1/64) #t) events)))
            (loop (+ bar 1) events)))))

;; 确定性的“人手感”：把 humanize 后的音符收回 84 拍 span，防止末尾音符越界
;; 被 clip 截断。seed 区分左右手，timing 单位是拍，velocity 单位是 MIDI 力度。
(define (humanize-score pattern seed timing velocity)
  (let* ([humanized (pipe pattern (humanize seed timing velocity))]
         [events (map (lambda (event)
                        (let* ([start (min score-beats (car event))]
                               [end (min score-beats
                                         (+ start (cadr event)))])
                          (list start
                                (max 0 (- end start))
                                (caddr event)
                                (cadddr event))))
                      (pattern-events humanized))])
    (pattern-from-events events score-beats)))

;; 把演奏控制层附加到一条纯谱面 Pattern 上（保留已有控制事件）。
(define (layer-controls pattern events)
  (pattern-with-controls pattern
                         (append (pattern-controls pattern) events)))
