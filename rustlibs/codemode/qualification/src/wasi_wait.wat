(module
  (import "wasi_snapshot_preview1" "poll_oneoff"
    (func $poll (param i32 i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (func (export "wait") (param $ns i64) (result i32)
    ;; Subscription 0 has userdata 42 and a relative monotonic clock.
    (i64.store (i32.const 0) (i64.const 42))
    (i32.store (i32.const 16) (i32.const 1))
    (i64.store (i32.const 24) (local.get $ns))
    (call $poll (i32.const 0) (i32.const 48) (i32.const 1) (i32.const 80))))
