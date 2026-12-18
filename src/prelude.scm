;;; mujic prelude: a thin, higher-order Scheme layer over the Rust primitives.
;;;
;;; Nothing in this file renders audio or touches the filesystem. It gives constructors
;;; pleasant signatures and turns symbolic effects into first-class functions
;;; (`Pattern -> Pattern`) that compose with `pipe`.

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

;; ---------------------------------------------------------------------------
;; Symbolic MIDI-like patterns (clip-local beat time, notes may overlap)
;; ---------------------------------------------------------------------------

(define (note pitch duration . maybe-velocity)
  (if (null? maybe-velocity)
      (%note pitch duration 90)
      (%note pitch duration (car maybe-velocity))))

;; Steel already has a built-in `rest` (list tail); the musical rest is `silence`.
(define (silence duration)
  (%rest duration))

;; A pitch name is a Scheme voice: (e4 duration [velocity]) calls the pitch name like a
;; function and returns a Pattern. The 128 MIDI pitch names (and flat aliases such as
;; db4 / bb2) are defined as calls to `pitch-voice` when the prelude is loaded.
(define (pitch-voice pitch)
  (lambda (duration . maybe-velocity)
    (if (null? maybe-velocity)
        (%note pitch duration 90)
        (%note pitch duration (car maybe-velocity)))))

;; A chord is itself a voice: ((chord c4 e4 g4) duration [velocity]).
;; Its notes all start together; their durations are independent inside a clip.
(define (%chord-voices voices duration velocity)
  (if (null? voices)
      (%empty)
      (%par2 ((car voices) duration velocity)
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

(define (phrase . body)
  (%phrase 4 body))

(define (phrase-in beats-per-bar . body)
  (%phrase beats-per-bar body))

;; Bar helper for MIDI clip positions/lengths (beats): (bars 4) = 16 beats in 4/4;
;; optional second argument is beats per bar, e.g. (bars 2 3) = 6 beats in 3/4.
(define (bars count . maybe-beats-per-bar)
  (* count (if (null? maybe-beats-per-bar) 4 (car maybe-beats-per-bar))))

(define (%seq-all pieces)
  (if (null? pieces)
      (%empty)
      (%seq2 (car pieces) (%seq-all (cdr pieces)))))

(define (%par-all pieces)
  (if (null? pieces)
      (%empty)
      (%par2 (car pieces) (%par-all (cdr pieces)))))

(define (seq . pieces) (%seq-all pieces))
(define (par . pieces) (%par-all pieces))

;; Symbolic effects: each constructor returns Pattern -> Pattern.
(define (transpose semitones) (lambda (pattern) (%transpose semitones pattern)))
(define (stretch factor) (lambda (pattern) (%stretch factor pattern)))
(define (velocity-ramp from to) (lambda (pattern) (%velocity-ramp from to pattern)))
(define (echo delay decay times) (lambda (pattern) (%echo pattern delay decay times)))
(define (repeat count) (lambda (pattern) (%repeat count pattern)))

;; ---------------------------------------------------------------------------
;; Clips, sources and audio-rate effects ("shaders" on stereo buffers)
;; ---------------------------------------------------------------------------

;; MIDI clip positions/lengths are in beats (use `bars` to write bars).
(define (midi-clip at length pattern)
  (%midi-clip at length pattern))

;; Audio clip times are in real seconds, independent of the session tempo:
;; (audio-clip at-seconds length-seconds source offset-seconds [gain]).
(define (audio-clip at-seconds length-seconds source offset-seconds . maybe-gain)
  (if (null? maybe-gain)
      (%audio-clip at-seconds length-seconds source offset-seconds 1.0)
      (%audio-clip at-seconds length-seconds source offset-seconds (car maybe-gain))))

;; SoundFont instrument descriptor: (soundfont path bank program gain).
(define (soundfont path bank program gain)
  (%soundfont path bank program gain))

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

(define (midi-track name source clips bus fx gain pan)
  (%midi-track name source clips bus fx gain pan))

(define (audio-track name clips bus fx gain pan)
  (%audio-track name clips bus fx gain pan))

(define (bus name parent fx gain pan)
  (%bus name parent fx gain pan))

(define (session tempo master-fx buses tracks)
  (%session tempo master-fx buses tracks))
