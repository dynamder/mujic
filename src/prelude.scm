;;; mujic prelude: the Scheme standard library over the small Rust core.
;;;
;;; Nothing in this file renders audio or touches the filesystem. Pattern construction,
;;; transformations, bar validation and expressive control events are ordinary Scheme code
;;; over plain lists; the Rust core only validates/stores values and the renderer plays them.
;;; Source spans are captured when these macros expand (`syntax-span`) so render diagnostics
;;; can point back at the Scheme definition.

;; `pipe` is deliberately an ordinary higher-order function, not a macro: Steel's built-in
;; `->` / `~>` thread by inserting arguments into a form, whereas our effects are values.
;;   (pipe pattern (transpose 12) (echo 3/4 0.3 2))
;; The recursive worker has fixed arity to sidestep a Steel 0.8.x variadic codegen quirk.
(define (pipe-apply value steps)
  (if (null? steps)
      value
      (pipe-apply ((car steps) value) (cdr steps))))

(define (pipe value . steps)
  (pipe-apply value steps))

;; Steel 0.8.3 cannot turn a rational literal carried through a macro argument back into
;; an expression (`1/2` -> ConversionError). Macro transformers use this helper to rewrite
;; rational syntax atoms into `(/ numerator denominator)` while preserving every node's span;
;; quoted forms are rebuilt with `quote`/`list` so quoted rational data keeps its value.
(define-syntax sanitize-args
  (syntax-rules ()
    [(_ stx-expr)
     (let ()
       (define (quoted-expr v)
         (if (syntax? v)
             (let ([inner (syntax-e v)]
                   [span (syntax-span v)])
               (cond
                 [(and (rational? inner)
                       (exact? inner)
                       (not (integer? inner)))
                  (syntax/loc (list '/ (numerator inner) (denominator inner)) span)]
                 [(symbol? inner)
                  (syntax/loc (list 'quote inner) span)]
                 [(list? inner)
                  (syntax/loc (cons 'list (map quoted-expr inner)) span)]
                 [else v]))
             v))
       (define (sanitize-one v)
         (if (syntax? v)
             (let ([inner (syntax-e v)]
                   [span (syntax-span v)])
               (cond
                 [(and (list? inner)
                       (not (null? inner))
                       (symbol? (car inner))
                       (or (equal? (to-string (car inner)) "quote")
                           (equal? (to-string (car inner)) "quasiquote")))
                  (if (equal? (to-string (car inner)) "quote")
                      (quoted-expr (cadr inner))
                      v)]
                 [(and (rational? inner)
                       (exact? inner)
                       (not (integer? inner)))
                  (syntax/loc (list '/ (numerator inner) (denominator inner)) span)]
                 [(list? inner)
                  (syntax/loc (map sanitize-one inner) span)]
                 [else v]))
             v))
       (map sanitize-one (cdr (syntax-e stx-expr))))]))

;; ---------------------------------------------------------------------------
;; Plain event data helpers
;; ---------------------------------------------------------------------------

(define (beat-text value)
  (cond
    ((and (number? value) (integer? value)) (number->string value))
    ((and (number? value) (exact? value))
     (string-append (number->string (numerator value))
                    "/"
                    (number->string (denominator value))))
    (else (to-string value))))

(define (round-positive value)
  (floor (+ value 0.5)))

(define (shift-note by event)
  (cons (+ (car event) by) (cdr event)))

(define (shift-control by event)
  (let ([tag (car event)])
    (cond
      ((eq? tag 'cc)
       (list 'cc (+ (cadr event) by) (caddr event) (cadddr event)))
      ((eq? tag 'pitch-bend)
       (list 'pitch-bend (+ (cadr event) by) (caddr event)))
      ((eq? tag 'channel-aftertouch)
       (list 'channel-aftertouch (+ (cadr event) by) (caddr event)))
      ((eq? tag 'poly-aftertouch)
       (list 'poly-aftertouch (+ (cadr event) by) (caddr event) (cadddr event)))
      ((eq? tag 'note-expression)
       (list 'note-expression (+ (cadr event) by) (caddr event)
             (cadddr event) (car (cddddr event))))
      (else event))))

(define (scale-control factor event)
  (let ([tag (car event)])
    (cond
      ((eq? tag 'cc)
       (list 'cc (* (cadr event) factor) (caddr event) (cadddr event)))
      ((eq? tag 'pitch-bend)
       (list 'pitch-bend (* (cadr event) factor) (caddr event)))
      ((eq? tag 'channel-aftertouch)
       (list 'channel-aftertouch (* (cadr event) factor) (caddr event)))
      ((eq? tag 'poly-aftertouch)
       (list 'poly-aftertouch (* (cadr event) factor) (caddr event) (cadddr event)))
      ((eq? tag 'note-expression)
       (list 'note-expression (* (cadr event) factor) (caddr event)
             (cadddr event) (car (cddddr event))))
      (else event))))

;; Only note-targeted controls know a sounding pitch; transpose keeps them aligned with the
;; transposed notes while leaving channel-wide controls (CC, pitch bend, aftertouch) alone.
(define (transpose-control semitones event)
  (let ([tag (car event)])
    (cond
      ((eq? tag 'poly-aftertouch)
       (list 'poly-aftertouch (cadr event)
             (+ (caddr event) semitones) (cadddr event)))
      ((eq? tag 'note-expression)
       (list 'note-expression (cadr event)
             (+ (caddr event) semitones) (cadddr event) (car (cddddr event))))
      (else event))))

(define (concat-lists lists)
  (if (null? lists)
      (list)
      (append (car lists) (concat-lists (cdr lists)))))

;; ---------------------------------------------------------------------------
;; Pattern data protocol
;; ---------------------------------------------------------------------------
;; Pattern values are inspected and rebuilt as plain Scheme lists, so libraries can
;; map/filter/transform events without new DSLs or opaque helper types.
;; Note records:    (start duration pitch velocity)
;; Control records: (cc at controller value) and (pitch-bend at amount)

(define (note-event start duration pitch . maybe-velocity)
  (list start duration pitch (if (null? maybe-velocity) 90 (car maybe-velocity))))

(define (pattern-events pattern) (%pattern-events pattern))

;; VST3 note-expression type IDs 0..5 have standard names; custom IDs stay numeric.
(define (note-expression-kind-name id)
  (cond
    ((= id 0) 'volume)
    ((= id 1) 'pan)
    ((= id 2) 'tuning)
    ((= id 3) 'vibrato)
    ((= id 4) 'expression)
    ((= id 5) 'brightness)
    (else id)))

;; Core raw records use integer tags (0 = cc, 1 = pitch-bend, 2 = channel-aftertouch,
;; 3 = poly-aftertouch, 4 = note-expression); the standard library turns them into ordinary
;; tagged lists with interned Scheme symbols.
(define (pattern-controls pattern)
  (map (lambda (record)
         (let ([tag (car record)])
           (cond
             ((= tag 0)
              (list 'cc (cadr record) (caddr record) (cadddr record)))
             ((= tag 1)
              (list 'pitch-bend (cadr record) (caddr record)))
             ((= tag 2)
              (list 'channel-aftertouch (cadr record) (caddr record)))
             ((= tag 3)
              (list 'poly-aftertouch (cadr record) (caddr record) (cadddr record)))
             (else
              (list 'note-expression (cadr record) (caddr record)
                    (note-expression-kind-name (cadddr record))
                    (car (cddddr record)))))))
       (%pattern-controls pattern)))

(define (pattern-span pattern) (%pattern-span pattern))

;; Constructors are `defmacro`s that embed the call-site span captured at macro expansion
;; time with `syntax-span`. That gives accurate provenance even in tail position, where a
;; normal wrapper function or runtime `current-function-span` would lose the caller frame.

(defmacro (pattern-from-events stx)
  (let ([args (sanitize-args stx)])
    (if (null? (cdr args))
        `(%make-pattern (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) (list) #f)
        `(%make-pattern (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) (list) ,(cadr args)))))

(defmacro (pattern-from-controls stx)
  (let ([args (sanitize-args stx)])
    (if (null? (cdr args))
        `(%make-pattern (quote ,(syntax-span (car (syntax-e stx)))) (list) ,(car args) #f)
        `(%make-pattern (quote ,(syntax-span (car (syntax-e stx)))) (list) ,(car args) ,(cadr args)))))

;; Replace a pattern's control events; note events and span are preserved.
(defmacro (pattern-with-controls stx)
  (let ([args (sanitize-args stx)])
    `(%make-pattern (quote ,(syntax-span (car (syntax-e stx))))
                    (pattern-events ,(car args))
                    ,(cadr args)
                    (pattern-span ,(car args)))))

;; Pattern transformer that appends control events at pattern-local beats:
;;   (pipe phrase (controls (sustain 0 #t) (sustain 4 #f)))
(define (make-controls source events)
  (lambda (pattern)
    (%make-pattern source
                   (pattern-events pattern)
                   (append (pattern-controls pattern) events)
                   (pattern-span pattern))))

(defmacro (controls stx)
  (let ([args (sanitize-args stx)])
    `(make-controls (quote ,(syntax-span (car (syntax-e stx)))) (list ,@args))))

;; Control/expression event constructors return ordinary records. CC covers sustain
;; (64), expression (11), modulation (1), volume (7), pan (10), etc.
(define (make-cc source at controller value)
  (%check-cc source at controller value)
  (list 'cc at controller value))

(define (make-pitch-bend source at amount)
  (%check-pitch-bend source at amount)
  (list 'pitch-bend at amount))

(defmacro (cc stx)
  (let ([args (sanitize-args stx)])
    `(make-cc (quote ,(syntax-span (car (syntax-e stx))))
              ,(car args) ,(cadr args) ,(caddr args))))

(defmacro (pitch-bend stx)
  (let ([args (sanitize-args stx)])
    `(make-pitch-bend (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) ,(cadr args))))

(define (make-sustain source at down?)
  (let ([value (if down? 127 0)])
    (%check-cc source at 64 value)
    (list 'cc at 64 value)))

(defmacro (sustain stx)
  (let ([args (sanitize-args stx)])
    `(make-sustain (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) ,(cadr args))))

(defmacro (expression stx)
  (let ([args (sanitize-args stx)])
    `(make-cc (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) 11 ,(cadr args))))

(defmacro (modulation stx)
  (let ([args (sanitize-args stx)])
    `(make-cc (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) 1 ,(cadr args))))

(defmacro (channel-volume stx)
  (let ([args (sanitize-args stx)])
    `(make-cc (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) 7 ,(cadr args))))

(defmacro (channel-pan stx)
  (let ([args (sanitize-args stx)])
    `(make-cc (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) 10 ,(cadr args))))

;; Channel pressure (aftertouch) applies to the whole MIDI channel; poly-aftertouch targets
;; one sounding pitch. VST3 note-expression targets the most recent active note of a pitch
;; and uses normalized 0..=1 values (0..5 standard kinds or a custom type ID).
(define (make-channel-aftertouch source at pressure)
  (%check-channel-aftertouch source at pressure)
  (list 'channel-aftertouch at pressure))

(defmacro (channel-aftertouch stx)
  (let ([args (sanitize-args stx)])
    `(make-channel-aftertouch (quote ,(syntax-span (car (syntax-e stx))))
                              ,(car args) ,(cadr args))))

(define (make-poly-aftertouch source at pitch pressure)
  (%check-poly-aftertouch source at pitch pressure)
  (list 'poly-aftertouch at pitch pressure))

(defmacro (poly-aftertouch stx)
  (let ([args (sanitize-args stx)])
    `(make-poly-aftertouch (quote ,(syntax-span (car (syntax-e stx))))
                           ,(car args) ,(cadr args) ,(caddr args))))

(define (make-note-expression source at pitch kind value)
  (%check-note-expression source at pitch kind value)
  (list 'note-expression at pitch kind value))

(defmacro (note-expression stx)
  (let ([args (sanitize-args stx)])
    `(make-note-expression (quote ,(syntax-span (car (syntax-e stx))))
                           ,(car args) ,(cadr args) ,(caddr args) ,(cadddr args))))

;; ---------------------------------------------------------------------------
;; Pattern constructors and transformations (implemented in Scheme)
;; ---------------------------------------------------------------------------

(define (empty-pattern)
  (%make-pattern #f (list) (list) 0))

(defmacro (note stx)
  (let* ([args (sanitize-args stx)]
         [velocity (if (null? (cddr args)) 90 (caddr args))])
    `(%make-pattern (quote ,(syntax-span (car (syntax-e stx))))
                    (list (list 0 ,(cadr args) ,(car args) ,velocity))
                    (list)
                    ,(cadr args))))

;; Steel already has a built-in `rest` (list tail); the musical rest is `silence`.
(define (make-silence source duration)
  (if (and (number? duration) (> duration 0))
      (%make-pattern source (list) (list) duration)
      (error-with-span source "silence: duration must be positive")))

(defmacro (silence stx)
  (let ([args (sanitize-args stx)])
    `(make-silence (quote ,(syntax-span (car (syntax-e stx)))) ,(car args))))

;; A pitch name is a Scheme voice: (e4 duration [velocity]) calls the pitch name like a
;; function and returns a Pattern. The 128 MIDI pitch names (and flat aliases such as
;; db4 / bb2) are defined as calls to `pitch-voice` when the prelude is loaded.
(define (pitch-voice pitch)
  (lambda (duration . maybe-velocity)
    (let ([velocity (if (null? maybe-velocity) 90 (car maybe-velocity))])
      (%make-pattern (current-function-span)
                     (list (list 0 duration pitch velocity))
                     (list)
                     duration))))

(define (seq-two first second)
  (let ([offset (pattern-span first)])
    (%make-pattern #f
                   (append (pattern-events first)
                           (map (lambda (event) (shift-note offset event))
                                (pattern-events second)))
                   (append (pattern-controls first)
                           (map (lambda (event) (shift-control offset event))
                                (pattern-controls second)))
                   (+ (pattern-span first) (pattern-span second)))))

(define (seq-list pieces)
  (if (null? pieces)
      (empty-pattern)
      (if (null? (cdr pieces))
          (car pieces)
          (seq-two (car pieces) (seq-list (cdr pieces))))))

(define (par-two first second)
  (%make-pattern #f
                 (append (pattern-events first) (pattern-events second))
                 (append (pattern-controls first) (pattern-controls second))
                 (if (> (pattern-span first) (pattern-span second))
                     (pattern-span first)
                     (pattern-span second))))

(define (par-list pieces)
  (if (null? pieces)
      (empty-pattern)
      (if (null? (cdr pieces))
          (car pieces)
          (par-two (car pieces) (par-list (cdr pieces))))))

(define (seq . pieces) (seq-list pieces))
(define (par . pieces) (par-list pieces))

;; A chord is itself a voice: ((chord c4 e4 g4) duration [velocity]).
;; Its notes all start together; their durations are independent inside a clip.
(define (%chord-voices voices duration velocity)
  (if (null? voices)
      (empty-pattern)
      (par-two ((car voices) duration velocity)
               (%chord-voices (cdr voices) duration velocity))))

(define (chord . voices)
  (lambda (duration . maybe-velocity)
    (if (null? maybe-velocity)
        (%chord-voices voices duration 90)
        (%chord-voices voices duration (car maybe-velocity)))))

;; Plain Lisp notation: bars group events and `phrase` checks each bar's length in beats.
;;   (phrase
;;     (bar (e4 1/2) (a4 1/2) (c5 1) (b4 1/2) (a4 1/2) (e4 1)))
;; Default is 4 beats per bar; (phrase-in 3 (bar ...)) uses 3/4. Plain patterns outside
;; a `bar` are simply concatenated without a bar-length check.
(define (bar . events)
  (cons 'bar events))

(define (bar? item)
  (and (list? item)
       (not (null? item))
       (eq? (car item) 'bar)))

(define (phrase-items source beats-per-bar items bar-number result)
  (if (null? items)
      result
      (let ([item (car items)])
        (if (bar? item)
            (let* ([this-bar (seq-list (cdr item))]
                   [span (pattern-span this-bar)]
                   [next-bar (+ bar-number 1)])
              (cond
                ((= span 0)
                 (error-with-span
                  source
                  (string-append "phrase: bar "
                                 (number->string next-bar)
                                 " is empty; expected "
                                 (beat-text beats-per-bar)
                                 " beats")))
                ((not (= span beats-per-bar))
                 (error-with-span
                  source
                  (string-append "phrase: bar "
                                 (number->string next-bar)
                                 " has "
                                 (beat-text span)
                                 " beats, expected "
                                 (beat-text beats-per-bar))))
                (else
                 (phrase-items source beats-per-bar (cdr items) next-bar
                               (seq-two result this-bar)))))
            (phrase-items source beats-per-bar (cdr items) bar-number
                          (seq-two result item))))))

(define (phrase-build source beats-per-bar body)
  (phrase-items source beats-per-bar body 0 (empty-pattern)))

(define (phrase-in-build source beats-per-bar body)
  (if (and (number? beats-per-bar) (> beats-per-bar 0))
      (phrase-build source beats-per-bar body)
      (error-with-span source "phrase: beats-per-bar must be positive")))

(defmacro (phrase stx)
  (let ([args (sanitize-args stx)])
    `(phrase-build (quote ,(syntax-span (car (syntax-e stx)))) 4 (list ,@args))))

(defmacro (phrase-in stx)
  (let ([args (sanitize-args stx)])
    `(phrase-in-build (quote ,(syntax-span (car (syntax-e stx))))
                      ,(car args)
                      (list ,@(cdr args)))))

;; Bar helper for MIDI clip positions/lengths (beats): (bars 4) = 16 beats in 4/4;
;; optional second argument is beats per bar, e.g. (bars 2 3) = 6 beats in 3/4.
(define (bars count . maybe-beats-per-bar)
  (* count (if (null? maybe-beats-per-bar) 4 (car maybe-beats-per-bar))))

;; Symbolic effects: each constructor validates its arguments and returns Pattern -> Pattern.
;; Macros capture the call-site span inline; the helpers below do the actual transformation.
(define (make-transpose source semitones)
  (if (and (exact-integer? semitones) (>= semitones -127) (<= semitones 127))
      (lambda (pattern)
        (%make-pattern #f
                       (map (lambda (event)
                              (list (car event)
                                    (cadr event)
                                    (+ (caddr event) semitones)
                                    (cadddr event)))
                            (pattern-events pattern))
                       (map (lambda (event) (transpose-control semitones event))
                            (pattern-controls pattern))
                       (pattern-span pattern)))
      (error-with-span source "transpose: semitones must be in -127..=127")))

(defmacro (transpose stx)
  (let ([args (sanitize-args stx)])
    `(make-transpose (quote ,(syntax-span (car (syntax-e stx)))) ,(car args))))

(define (make-stretch source factor)
  (if (and (real? factor) (> factor 0))
      (lambda (pattern)
        (%make-pattern #f
                       (map (lambda (event)
                              (list (* (car event) factor)
                                    (* (cadr event) factor)
                                    (caddr event)
                                    (cadddr event)))
                            (pattern-events pattern))
                       (map (lambda (event) (scale-control factor event))
                            (pattern-controls pattern))
                       (* (pattern-span pattern) factor)))
      (error-with-span source "stretch: factor must be a positive number")))

(defmacro (stretch stx)
  (let ([args (sanitize-args stx)])
    `(make-stretch (quote ,(syntax-span (car (syntax-e stx)))) ,(car args))))

(define (make-velocity-ramp source from to)
  (if (and (exact-integer? from) (>= from 1) (<= from 127)
           (exact-integer? to) (>= to 1) (<= to 127))
      (lambda (pattern)
        (let ([events (pattern-events pattern)])
          (if (null? events)
              pattern
              (let* ([onsets (map car events)]
                     [first-onset (apply min onsets)]
                     [last-onset (apply max onsets)])
                (%make-pattern
                 #f
                 (map (lambda (event)
                        (let* ([onset (car event)]
                               [fraction (if (> last-onset first-onset)
                                             (/ (- onset first-onset)
                                                (- last-onset first-onset))
                                             0)]
                               [velocity (round-positive
                                          (+ from (* (- to from) fraction)))])
                          (list onset
                                (cadr event)
                                (caddr event)
                                (max 1 (min 127 velocity)))))
                      events)
                 (pattern-controls pattern)
                 (pattern-span pattern))))))
      (error-with-span source
                       "velocity-ramp: start and end velocity must be in 1..=127")))

(defmacro (velocity-ramp stx)
  (let ([args (sanitize-args stx)])
    `(make-velocity-ramp (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) ,(cadr args))))

(define (echo-versions event times delay decay index)
  (if (> index times)
      (list)
      (let ([velocity (round-positive
                       (* (cadddr event) (expt decay index)))])
        (if (<= velocity 0)
            (list)
            (cons (list (+ (car event) (* delay index))
                        (cadr event)
                        (caddr event)
                        (min velocity 127))
                  (echo-versions event times delay decay (+ index 1)))))))

(define (max-event-end events span)
  (if (null? events)
      span
      (let ([end (+ (car (car events)) (cadr (car events)))])
        (max-event-end (cdr events) (if (> end span) end span)))))

(define (make-echo source delay decay times)
  (if (and (real? delay) (> delay 0)
           (real? decay) (>= decay 0) (<= decay 1)
           (exact-integer? times) (>= times 0) (<= times 32))
      (lambda (pattern)
        (let* ([events (pattern-events pattern)]
               [echoes (concat-lists
                        (map (lambda (event)
                               (echo-versions event times delay decay 1))
                             events))]
               [all (append events echoes)])
          (%make-pattern #f
                         all
                         (pattern-controls pattern)
                         (max-event-end all (pattern-span pattern)))))
      (error-with-span source
                       "echo: expected positive delay, decay in 0..=1 and times in 0..=32")))

(defmacro (echo stx)
  (let ([args (sanitize-args stx)])
    `(make-echo (quote ,(syntax-span (car (syntax-e stx))))
                ,(car args) ,(cadr args) ,(caddr args))))

(define (repeat-notes notes span times index)
  (if (>= index times)
      (list)
      (append (map (lambda (event) (shift-note (* span index) event)) notes)
              (repeat-notes notes span times (+ index 1)))))

(define (repeat-controls controls span times index)
  (if (>= index times)
      (list)
      (append (map (lambda (event) (shift-control (* span index) event)) controls)
              (repeat-controls controls span times (+ index 1)))))

(define (make-repeat source count)
  (if (and (exact-integer? count) (>= count 0) (<= count 512))
      (lambda (pattern)
        (let ([span (pattern-span pattern)])
          (%make-pattern #f
                         (repeat-notes (pattern-events pattern) span count 0)
                         (repeat-controls (pattern-controls pattern) span count 0)
                         (* span count))))
      (error-with-span source "repeat: count must be in 0..=512")))

(defmacro (repeat stx)
  (let ([args (sanitize-args stx)])
    `(make-repeat (quote ,(syntax-span (car (syntax-e stx)))) ,(car args))))

;; ---------------------------------------------------------------------------
;; Composition standard library: random, Euclid, scales/chords, voice leading, groove
;; ---------------------------------------------------------------------------
;; All helpers are ordinary pure Scheme functions over numbers and lists. There is no
;; hidden random state: a seed/state is an explicit argument, and every result is
;; deterministic for the same inputs.

(define rng-modulus 4294967296)

(define (rng-normalize seed)
  (if (and (exact-integer? seed) (>= seed 0))
      (modulo seed rng-modulus)
      (error "rng: seed/state must be a non-negative exact integer")))

(define (rng seed)
  (rng-normalize seed))

;; Linear congruential step on a 32-bit state; arithmetic stays below 2^53 so it is
;; exact in both fixnum and flonum implementations.
(define (rng-step state)
  (modulo (+ (* (rng-normalize state) 1664525) 1013904223) rng-modulus))

;; Returns (list value next-state), where value is a float in [0, 1).
(define (rng-next state)
  (let ([next (rng-step state)])
    (list (/ (* 1.0 next) 4294967296.0) next)))

(define (rng-combine seed index)
  (let* ([base (rng-normalize seed)]
         [offset (modulo (* (modulo (+ index 1) rng-modulus) 1013904223) rng-modulus)])
    (rng-step (rng-step (modulo (+ base offset) rng-modulus)))))

;; Deterministic hash-style sample for a seed and non-negative index.
(define (random-float seed index)
  (if (and (exact-integer? index) (>= index 0))
      (/ (* 1.0 (rng-combine seed index)) 4294967296.0)
      (error "random-float: index must be a non-negative exact integer")))

(define (random-int seed index bound)
  (if (and (exact-integer? index) (>= index 0)
           (exact-integer? bound) (> bound 0))
      (modulo (rng-combine seed index) bound)
      (error "random-int: index must be non-negative and bound must be a positive exact integer")))

(define (chance seed index probability)
  (if (and (real? probability) (>= probability 0) (<= probability 1))
      (< (random-float seed index) probability)
      (error "chance: probability must be in 0..=1")))

(define probability chance)

(define (random-choice seed index items)
  (if (null? items)
      (error "random-choice: cannot choose from an empty list")
      (list-ref items (random-int seed index (length items)))))

(define (random-sequence seed count)
  (if (and (exact-integer? count) (>= count 0))
      (let loop ([state (rng-normalize seed)] [remaining count] [result (list)])
        (if (= remaining 0)
            (reverse result)
            (let* ([next (rng-next state)]
                   [value (car next)]
                   [next-state (cadr next)])
              (loop next-state (- remaining 1) (cons value result)))))
      (error "random-sequence: count must be a non-negative exact integer")))

(define (pitch-number pitch)
  (%pitch-number #f pitch))

;; ---------------------------------------------------------------------------
;; Scales, chords and voice leading
;; ---------------------------------------------------------------------------

(define (lookup-table table name what)
  (let loop ([entries table])
    (cond
      ((null? entries)
       (error (string-append "unknown " what " `" (to-string name) "`")))
      ((eq? name (car (car entries))) (cadr (car entries)))
      (else (loop (cdr entries))))))

(define scale-table
  (list
    (list 'major (list 0 2 4 5 7 9 11))
    (list 'minor (list 0 2 3 5 7 8 10))
    (list 'natural-minor (list 0 2 3 5 7 8 10))
    (list 'harmonic-minor (list 0 2 3 5 7 8 11))
    (list 'melodic-minor (list 0 2 3 5 7 9 11))
    (list 'dorian (list 0 2 3 5 7 9 10))
    (list 'phrygian (list 0 1 3 5 7 8 10))
    (list 'lydian (list 0 2 4 6 7 9 11))
    (list 'mixolydian (list 0 2 4 5 7 9 10))
    (list 'locrian (list 0 1 3 5 6 8 10))
    (list 'pentatonic-major (list 0 2 4 7 9))
    (list 'pentatonic-minor (list 0 3 5 7 10))
    (list 'blues (list 0 3 5 6 7 10))
    (list 'whole-tone (list 0 2 4 6 8 10))
    (list 'chromatic (list 0 1 2 3 4 5 6 7 8 9 10 11))))

(define chord-table
  (list
    (list 'major (list 0 4 7))
    (list 'minor (list 0 3 7))
    (list 'diminished (list 0 3 6))
    (list 'augmented (list 0 4 8))
    (list 'sus2 (list 0 2 7))
    (list 'sus4 (list 0 5 7))
    (list 'major7 (list 0 4 7 11))
    (list 'minor7 (list 0 3 7 10))
    (list 'dominant7 (list 0 4 7 10))
    (list 'dim7 (list 0 3 6 9))
    (list 'half-dim7 (list 0 3 6 10))
    (list 'minor-major7 (list 0 3 7 11))
    (list 'add9 (list 0 4 7 14))
    (list 'major9 (list 0 4 7 11 14))
    (list 'minor9 (list 0 3 7 10 14))
    (list 'dominant9 (list 0 4 7 10 14))))

(define (scale-octave-offsets intervals octaves octave)
  (if (= octave octaves)
      (list (* octaves 12))
      (append (map (lambda (interval) (+ (* octave 12) interval)) intervals)
              (scale-octave-offsets intervals octaves (+ octave 1)))))

(define (scale-pitches root name . maybe-octaves)
  (let* ([octaves (if (null? maybe-octaves) 1 (car maybe-octaves))]
         [intervals (lookup-table scale-table name "scale")]
         [root-midi (%pitch-number #f root)])
    (if (and (exact-integer? octaves) (>= octaves 1) (<= octaves 8))
        (let ([last-pitch (+ root-midi (* octaves 12))])
          (if (> last-pitch 127)
              (error "scale-pitches: scale exceeds MIDI range 0..=127")
              (map (lambda (offset) (+ root-midi offset))
                   (scale-octave-offsets intervals octaves 0))))
        (error "scale-pitches: octaves must be an exact integer in 1..=8"))))

(define (chord-pitches root name)
  (let* ([intervals (lookup-table chord-table name "chord")]
         [root-midi (%pitch-number #f root)]
         [pitches (map (lambda (interval) (+ root-midi interval)) intervals)])
    (if (> (apply max pitches) 127)
        (error "chord-pitches: chord exceeds MIDI range 0..=127")
        pitches)))

(define (sequential-events pitches step-beats velocity index)
  (if (null? pitches)
      (list)
      (cons (list (* index step-beats) step-beats (car pitches) velocity)
            (sequential-events (cdr pitches) step-beats velocity (+ index 1)))))

(define (make-scale-notes source root name step-beats velocity)
  (if (and (real? step-beats) (> step-beats 0))
      (let* ([pitches (scale-pitches root name)]
             [events (sequential-events pitches step-beats velocity 0)])
        (%make-pattern source events (list) (* (length pitches) step-beats)))
      (error-with-span source "scale-notes: step-beats must be positive")))

(defmacro (scale-notes stx)
  (let* ([args (sanitize-args stx)]
         [velocity (if (null? (cdddr args)) 90 (cadddr args))])
    `(make-scale-notes (quote ,(syntax-span (car (syntax-e stx))))
                       ,(car args) ,(cadr args) ,(caddr args) ,velocity)))

(define (make-chord-notes source root name duration velocity)
  (if (and (real? duration) (> duration 0))
      (let* ([pitches (chord-pitches root name)]
             [events (map (lambda (pitch) (list 0 duration pitch velocity)) pitches)])
        (%make-pattern source events (list) duration))
      (error-with-span source "chord-notes: duration must be positive")))

(defmacro (chord-notes stx)
  (let* ([args (sanitize-args stx)]
         [velocity (if (null? (cdddr args)) 90 (cadddr args))])
    `(make-chord-notes (quote ,(syntax-span (car (syntax-e stx))))
                       ,(car args) ,(cadr args) ,(caddr args) ,velocity)))

(define (pitch-distance-to-list pitch pitches)
  (if (null? pitches)
      1000000
      (let loop ([rest pitches] [best 1000000])
        (if (null? rest)
            best
            (let ([distance (abs (- pitch (car rest)))])
              (loop (cdr rest) (if (< distance best) distance best)))))))

(define (choose-voiced-pitch low high pc fallback from)
  (let loop ([pitch low] [best #f] [best-score #f])
    (cond
      ((> pitch high)
       (if best
           best
           (error (string-append
                   "voice-lead: no pitch in range "
                   (number->string low) ".." (number->string high)
                   " for pitch class " (number->string pc)))))
      ((= (modulo pitch 12) pc)
       (let ([score (if (null? from)
                        (abs (- pitch fallback))
                        (pitch-distance-to-list pitch from))])
         (if (or (not best) (< score best-score))
             (loop (+ pitch 1) pitch score)
             (loop (+ pitch 1) best best-score))))
      (else (loop (+ pitch 1) best best-score)))))

(define (insert-number value sorted)
  (cond
    ((null? sorted) (list value))
    ((<= value (car sorted)) (cons value sorted))
    (else (cons (car sorted) (insert-number value (cdr sorted))))))

(define (sort-numbers values)
  (if (null? values)
      (list)
      (insert-number (car values) (sort-numbers (cdr values)))))

(define (voicing-pitches chord)
  (map (lambda (pitch) (%pitch-number #f pitch)) chord))

(define (voice-lead-normalized from to low high)
  (let loop ([remaining to] [result (list)])
    (if (null? remaining)
        (sort-numbers (reverse result))
        (let* ([target (car remaining)]
               [selected (choose-voiced-pitch low high (modulo target 12) target from)])
          (loop (cdr remaining) (cons selected result))))))

;; Put a target chord into the octave placement that moves each voice least from `from`.
;; Optional low/high bound the allowed MIDI range (default 48..84). Pitch names are accepted.
(define (voice-lead from to . maybe-range)
  (let* ([low (if (null? maybe-range) 48 (car maybe-range))]
         [high (if (or (null? maybe-range) (null? (cdr maybe-range)))
                   84
                   (cadr maybe-range))])
    (if (and (exact-integer? low) (exact-integer? high)
             (>= low 0) (<= high 127) (<= low high) (>= (- high low) 11))
        (voice-lead-normalized (voicing-pitches from) (voicing-pitches to) low high)
        (error "voice-lead: range must be exact MIDI integers with 0 <= low <= high <= 127 and at least one octave"))))

(define (voice-leading-normalized chords low high)
  (if (null? chords)
      (list)
      (let loop ([remaining (cdr chords)]
                 [previous (car chords)]
                 [result (list (car chords))])
        (if (null? remaining)
            (reverse result)
            (let ([next (voice-lead-normalized previous (car remaining) low high)])
              (loop (cdr remaining) next (cons next result)))))))

;; Smooth a list of chords: the first chord keeps its voicing; each subsequent chord uses
;; `voice-lead` relative to the previous result.
(define (voice-leading chords . maybe-range)
  (let* ([low (if (null? maybe-range) 48 (car maybe-range))]
         [high (if (or (null? maybe-range) (null? (cdr maybe-range)))
                   84
                   (cadr maybe-range))])
    (if (and (exact-integer? low) (exact-integer? high)
             (>= low 0) (<= high 127) (<= low high) (>= (- high low) 11))
        (if (null? chords)
            (list)
            (voice-leading-normalized
             (map (lambda (chord) (if (null? chord) (list) (voicing-pitches chord)))
                  chords)
             low high))
        (error "voice-leading: range must be exact MIDI integers with 0 <= low <= high <= 127 and at least one octave"))))

;; ---------------------------------------------------------------------------
;; Euclidean rhythm
;; ---------------------------------------------------------------------------
;; Bjorklund distribution as a plain boolean list, rotated so step 0 is an onset.
(define (euclid-tables divisor rem counts remainders)
  (let* ([q (quotient divisor rem)]
         [r (modulo divisor rem)]
         [counts (append counts (list q))]
         [remainders (append remainders (list r))])
    (if (<= r 1)
        (list (append counts (list rem)) remainders)
        (euclid-tables rem r counts remainders))))

(define (euclid-build level counts remainders)
  (cond
    ((= level -1) (list 0))
    ((= level -2) (list 1))
    (else
     (let loop ([remaining (list-ref counts level)] [result (list)])
       (if (= remaining 0)
           (if (= 0 (list-ref remainders level))
               result
               (append result (euclid-build (- level 2) counts remainders)))
           (loop (- remaining 1)
                 (append result (euclid-build (- level 1) counts remainders))))))))

(define (rotate-to-one bits)
  (let loop ([before (list)] [rest bits])
    (cond
      ((null? rest) bits)
      ((= (car rest) 1) (append rest before))
      (else (loop (append before (list (car rest))) (cdr rest))))))

(define (repeat-bit bit count)
  (if (<= count 0)
      (list)
      (cons bit (repeat-bit bit (- count 1)))))

(define (euclid-bits hits steps)
  (if (and (exact-integer? hits) (exact-integer? steps)
           (>= hits 0) (>= steps 0) (<= hits steps))
      (cond
        ((= steps 0) (list))
        ((= hits 0) (repeat-bit 0 steps))
        ((= hits steps) (repeat-bit 1 steps))
        (else
         (let* ([tables (euclid-tables (- steps hits) hits (list) (list hits))]
                [counts (car tables)]
                [remainders (cadr tables)]
                [level (- (length counts) 1)])
           (rotate-to-one (euclid-build level counts remainders)))))
      (error "euclid: hits and steps must be exact integers with 0 <= hits <= steps")))

;; Euclidean rhythm as booleans: (euclid 3 8) => (#t #f #f #t #f #f #t #f).
(define (euclid hits steps)
  (map (lambda (bit) (= bit 1)) (euclid-bits hits steps)))

(define (euclid-indices hits steps)
  (let ([bits (euclid-bits hits steps)])
    (let loop ([index 0] [rest bits] [result (list)])
      (if (null? rest)
          (reverse result)
          (loop (+ index 1) (cdr rest)
                (if (= (car rest) 1) (cons index result) result))))))

(define (make-euclid-notes source hits steps step-beats pitch velocity)
  (if (and (real? step-beats) (> step-beats 0))
      (let* ([indices (euclid-indices hits steps)]
             [events (map (lambda (index)
                            (list (* index step-beats) step-beats pitch velocity))
                          indices)]
             [span (* steps step-beats)])
        (%make-pattern source events (list) span))
      (error-with-span source "euclid-notes: step-beats must be positive")))

(defmacro (euclid-notes stx)
  (let* ([args (sanitize-args stx)]
         [velocity (if (null? (cddddr args)) 90 (car (cddddr args)))])
    `(make-euclid-notes (quote ,(syntax-span (car (syntax-e stx))))
                        ,(car args) ,(cadr args) ,(caddr args)
                        ,(cadddr args) ,velocity)))

;; ---------------------------------------------------------------------------
;; Groove: swing and humanize
;; ---------------------------------------------------------------------------

;; Shift events in the second half of each pair by amount * half-pair, clamped to the pair
;; end. Default pair length is one beat: 0 = straight, 1/3 = triplet swing, 1/2 = dotted.
(define (swing-time at amount pair)
  (let* ([pair-index (floor (/ at pair))]
         [position (- at (* pair-index pair))]
         [half (/ pair 2)])
    (if (>= position half)
        (+ at (min (* amount half) (- pair position)))
        at)))

(define (max-control-time controls span)
  (if (null? controls)
      span
      (let ([at (cadr (car controls))])
        (max-control-time (cdr controls) (if (> at span) at span)))))

(define (make-swing source amount pair)
  (if (and (real? amount) (>= amount 0) (<= amount 1)
           (real? pair) (> pair 0))
      (lambda (pattern)
        (let* ([events (map (lambda (event)
                              (let ([old (car event)])
                                (shift-note (- (swing-time old amount pair) old) event)))
                            (pattern-events pattern))]
               [controls (map (lambda (event)
                                (let ([old (cadr event)])
                                  (shift-control (- (swing-time old amount pair) old) event)))
                              (pattern-controls pattern))]
               [span (max-event-end events
                                    (max-control-time controls (pattern-span pattern)))])
          (%make-pattern #f events controls span)))
      (error-with-span source
                       "swing: amount must be in 0..=1 and pair beats must be positive")))

(defmacro (swing stx)
  (let* ([args (sanitize-args stx)]
         [pair (if (null? (cdr args)) 1 (cadr args))])
    `(make-swing (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) ,pair)))

(define (humanize-events events timing velocity state)
  (if (null? events)
      (list)
      (let* ([event (car events)]
             [r1 (rng-next state)]
             [r2 (rng-next (cadr r1))]
             [timing-jitter (* (- (* 2.0 (car r1)) 1.0) timing)]
             [velocity-jitter (* (- (* 2.0 (car r2)) 1.0) velocity)]
             [start (max 0 (+ (car event) timing-jitter))]
             [raw-velocity (max 1 (min 127 (+ (cadddr event) velocity-jitter)))]
             [new-event (list start (cadr event) (caddr event)
                              (round-positive raw-velocity))])
        (cons new-event
              (humanize-events (cdr events) timing velocity (cadr r2))))))

(define (make-humanize source seed timing velocity)
  (if (and (exact-integer? seed) (>= seed 0)
           (real? timing) (>= timing 0)
           (real? velocity) (>= velocity 0) (<= velocity 127))
      (lambda (pattern)
        (let* ([events (humanize-events (pattern-events pattern) timing velocity
                                        (rng-normalize seed))]
               [span (max-event-end events (pattern-span pattern))])
          (%make-pattern #f events (pattern-controls pattern) span)))
      (error-with-span source
                       "humanize: seed must be a non-negative exact integer, timing >= 0 and velocity in 0..=127")))

(defmacro (humanize stx)
  (let ([args (sanitize-args stx)])
    `(make-humanize (quote ,(syntax-span (car (syntax-e stx))))
                    ,(car args) ,(cadr args) ,(caddr args))))

;; ---------------------------------------------------------------------------
;; Clips, sources and audio-rate effects ("shaders" on stereo buffers)
;; ---------------------------------------------------------------------------

;; MIDI clip positions/lengths are in beats (use `bars` to write bars).
(defmacro (midi-clip stx)
  (let ([args (sanitize-args stx)])
    `(%midi-clip (quote ,(syntax-span (car (syntax-e stx))))
                 ,(car args) ,(cadr args) ,(caddr args))))

;; Audio clip times are in real seconds, independent of the session tempo:
;; (audio-clip at-seconds length-seconds source offset-seconds [gain]).
(defmacro (audio-clip stx)
  (let* ([args (sanitize-args stx)]
         [gain (if (null? (cddddr args)) 1.0 (car (cddddr args)))])
    `(%audio-clip (quote ,(syntax-span (car (syntax-e stx))))
                  ,(car args) ,(cadr args) ,(caddr args)
                  ,(cadddr args) ,gain)))

;; SoundFont instrument descriptor: (soundfont path bank program gain).
(defmacro (soundfont stx)
  (let ([args (sanitize-args stx)])
    `(%soundfont (quote ,(syntax-span (car (syntax-e stx))))
                 ,(car args) ,(cadr args) ,(caddr args) ,(cadddr args))))

;; VST3 instrument descriptor. The plugin path and preset path are resolved relative to the
;; project root (absolute paths are used as-is). Presets are `.vstpreset` or host preset
;; `.json` assets; source-level parameter overrides are normalized 0..1 and applied after the
;; preset, so they always win over it:
;;   (vst "C:/Plugins/Foo.vst3"
;;        (vst-preset "assets/foo-lead.vstpreset")
;;        (vst-param "Cutoff" 0.45)
;;        (vst-param 3 0.8))
(define (vst-preset path)
  (list 'preset path))

(define (vst-param param value)
  (list 'param param value))

(defmacro (vst stx)
  (let ([args (sanitize-args stx)])
    `(%vst (quote ,(syntax-span (car (syntax-e stx)))) ,(car args) (list ,@(cdr args)))))

;; List the parameters of a VST3 instrument; each record is plain data:
;;   (id name unit min max default step-count automatable)
;; Values are normalized 0..1; address parameters by ID (stable) or unique name. The path is
;; resolved from the current working directory, so an absolute path is safest in project code.
(defmacro (vst-parameters stx)
  (let ([args (sanitize-args stx)])
    `(%vst-parameters (quote ,(syntax-span (car (syntax-e stx)))) ,(car args))))

;; List the per-note expression dimensions a VST3 instrument advertises. Records are plain
;; data: (type-id kind title short-title unit min max default step-count bipolar one-shot
;; absolute). An empty list means the plugin does not implement INoteExpressionController.
(define (format-vst-note-expression records)
  (map (lambda (record)
         (let ([kind (list-ref record 0)])
           (list kind
                 (note-expression-kind-name kind)
                 (list-ref record 1)
                 (list-ref record 2)
                 (list-ref record 3)
                 (list-ref record 4)
                 (list-ref record 5)
                 (list-ref record 6)
                 (list-ref record 7)
                 (list-ref record 8)
                 (list-ref record 9)
                 (list-ref record 10))))
       records))

(defmacro (vst-note-expressions stx)
  (let ([args (sanitize-args stx)])
    `(format-vst-note-expression
      (%vst-note-expressions (quote ,(syntax-span (car (syntax-e stx)))) ,(car args)))))

;; Audio effects are first-class chain transformers: each constructor returns a function
;; `Fx -> Fx`, where Fx is an ordered list of audio nodes. `(fx)` is the empty chain and
;; `pipe` composes effects exactly like Pattern effects:
;;   (pipe (fx) (audio-highpass 40.0 0.7) (audio-reverb 14.0 1.6 0.5 0.2))
;; `(fx-chain effect ...)` is shorthand for seeding `pipe` with `(fx)`.
(define (fx) (list))

(define (fx-append chain effect)
  (append chain (list effect)))

(define (fx-effect effect)
  (lambda (chain) (fx-append chain effect)))

(define (fx-chain . steps)
  (pipe-apply (fx) steps))

(define (audio-delay time feedback mix)
  (fx-effect (%audio-delay time feedback mix)))

(define (audio-reverb room-size decay damping mix)
  (fx-effect (%audio-reverb room-size decay damping mix)))

(define (audio-lowpass cutoff q)
  (fx-effect (%audio-lowpass cutoff q)))

(define (audio-highpass cutoff q)
  (fx-effect (%audio-highpass cutoff q)))

(define (audio-bell frequency q gain-db)
  (fx-effect (%audio-bell frequency q gain-db)))

(define (audio-low-shelf frequency q gain-db)
  (fx-effect (%audio-low-shelf frequency q gain-db)))

(define (audio-high-shelf frequency q gain-db)
  (fx-effect (%audio-high-shelf frequency q gain-db)))

(define (audio-saturate drive mix)
  (fx-effect (%audio-saturate drive mix)))

(define (audio-chorus rate depth mix)
  (fx-effect (%audio-chorus rate depth mix)))

(define (audio-gain gain-db)
  (fx-effect (%audio-gain gain-db)))

(define (audio-limiter attack release)
  (fx-effect (%audio-limiter attack release)))

;; ---------------------------------------------------------------------------
;; DAW routing: track -> bus -> ... -> master
;; ---------------------------------------------------------------------------

(defmacro (midi-track stx)
  (let ([args (sanitize-args stx)])
    `(%midi-track (quote ,(syntax-span (car (syntax-e stx))))
                  ,@args)))

(defmacro (audio-track stx)
  (let ([args (sanitize-args stx)])
    `(%audio-track (quote ,(syntax-span (car (syntax-e stx))))
                   ,@args)))

(defmacro (bus stx)
  (let ([args (sanitize-args stx)])
    `(%bus (quote ,(syntax-span (car (syntax-e stx)))) ,@args)))

;; Automation events are ordinary lists: `(param at target value)` for a step and
;; `(ramp start end target from to)` for a linear segment. Targets are lists such as
;; `(list 'track "lead" 'gain)` or `(list 'track "lead" 'source 'param "Cutoff")`.
;; VST parameter values are normalized 0..1. Curves are generated by normal Scheme code
;; (map/recursion).
(define (make-param-event source at target value)
  (%check-param-event source at target value)
  (list 'param at target value))

(defmacro (param-event stx)
  (let ([args (sanitize-args stx)])
    `(make-param-event (quote ,(syntax-span (car (syntax-e stx))))
                       ,(car args) ,(cadr args) ,(caddr args))))

(define (make-param-ramp source start end target from to)
  (%check-param-ramp source start end target from to)
  (list 'ramp start end target from to))

(defmacro (param-ramp stx)
  (let ([args (sanitize-args stx)])
    `(make-param-ramp (quote ,(syntax-span (car (syntax-e stx))))
                      ,(car args) ,(cadr args) ,(caddr args)
                      ,(cadddr args) ,(car (cddddr args)))))

(defmacro (session stx)
  (let ([args (sanitize-args stx)])
    (if (null? (cddddr args))
        `(%session (quote ,(syntax-span (car (syntax-e stx))))
                   ,(car args) ,(cadr args) ,(caddr args)
                   ,(cadddr args) (list))
        `(%session (quote ,(syntax-span (car (syntax-e stx))))
                   ,(car args) ,(cadr args) ,(caddr args)
                   ,(cadddr args) ,(car (cddddr args))))))
