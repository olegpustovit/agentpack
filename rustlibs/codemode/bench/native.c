// Standalone benchmark. Build only the engine, without quickjs-libc.
#include "quickjs.h"
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

#define MIB (1024 * 1024)

static JSContext *open_cell(JSRuntime **runtime) {
    *runtime = JS_NewRuntime();
    assert(*runtime);
    JS_SetMemoryLimit(*runtime, 64 * MIB);
    JSContext *ctx = JS_NewContext(*runtime);
    assert(ctx);
    return ctx;
}

static void check(JSContext *ctx, const char *source, int32_t expected) {
    JSValue result = JS_Eval(ctx, source, strlen(source), "<cell>", JS_EVAL_TYPE_GLOBAL);
    int32_t value;
    assert(!JS_IsException(result));
    assert(JS_ToInt32(ctx, &value, result) == 0 && value == expected);
    JS_FreeValue(ctx, result);
}

static void verify_cap_and_globals(void) {
    JSRuntime *runtime;
    JSContext *ctx = open_cell(&runtime);
    check(ctx, "typeof std === 'undefined' && typeof os === 'undefined'", 1);
    check(ctx, "globalThis.blocked = 0; import('qjs:std').then(() => {}, () => { blocked = 1 }); 0", 0);
    JSContext *job_ctx;
    int status;
    while ((status = JS_ExecutePendingJob(runtime, &job_ctx)) > 0) {}
    assert(status == 0);
    check(ctx, "blocked", 1);
    check(ctx, "new Uint8Array(60 * 1024 * 1024).byteLength", 60 * MIB);
    const char *over = "const a = new Uint8Array(33 * 1024 * 1024);"
                       "const b = new Uint8Array(33 * 1024 * 1024); a.byteLength + b.byteLength";
    JSValue result = JS_Eval(ctx, over, strlen(over), "<cell>", JS_EVAL_TYPE_GLOBAL);
    assert(JS_IsException(result));
    JSValue exception = JS_GetException(ctx);
    const char *message = JS_ToCString(ctx, exception);
    assert(message && strstr(message, "out of memory"));
    JS_FreeCString(ctx, message);
    JS_FreeValue(ctx, exception);
    JS_FreeContext(ctx);
    JS_FreeRuntime(runtime);
}

static double now(void) {
    struct timespec time;
    assert(clock_gettime(CLOCK_MONOTONIC, &time) == 0);
    return time.tv_sec + time.tv_nsec / 1e9;
}

int main(void) {
    verify_cap_and_globals();
    for (int sample = 0; sample < 5; sample++) {
        double start = now();
        int cells = 0;
        double elapsed;
        do {
            JSRuntime *runtime;
            JSContext *ctx = open_cell(&runtime);
            check(ctx, "42", 42);
            JS_FreeContext(ctx);
            JS_FreeRuntime(runtime);
            cells++;
            elapsed = now() - start;
        } while (elapsed < 0.25);
        printf("native warm: %.0f ns/cell (%d cells)\n", elapsed * 1e9 / cells, cells);
    }
}
