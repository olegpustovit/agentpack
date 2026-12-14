// Linux benchmark worker for the fixed return-42 fixture and trusted prelude.
#include "quickjs.h"
#include <assert.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>

#define MIB (1024UL * 1024)

static JSValue finish(JSContext *ctx, JSValueConst self, int argc, JSValueConst *argv) {
    (void)self;
    assert(argc >= 2 && JS_ToBool(ctx, argv[0]) == 0);
    const char *result = JS_ToCString(ctx, argv[1]);
    assert(result && strcmp(result, "42") == 0);
    puts(result);
    JS_FreeCString(ctx, result);
    return JS_UNDEFINED;
}

static JSValue eval(JSContext *ctx, const char *source) {
    JSValue result = JS_Eval(ctx, source, strlen(source), "<fixture>", JS_EVAL_TYPE_GLOBAL);
    assert(!JS_IsException(result));
    return result;
}

int main(int argc, char **argv) {
    assert(argc == 2);
    const struct rlimit limit = {96 * MIB, 96 * MIB};
    assert(setrlimit(RLIMIT_AS, &limit) == 0);
    char request[16];
    assert(fgets(request, sizeof(request), stdin));
    if (strcmp(request, "limit\n") == 0) {
        errno = 0;
        void *block = malloc(128 * MIB);
        assert(!block && errno == ENOMEM);
        puts("ENOMEM");
        return 0;
    }
    assert(strcmp(request, "return\n") == 0);

    char source[16384];
    FILE *prelude = fopen(argv[1], "rb");
    assert(prelude);
    size_t size = fread(source, 1, sizeof(source) - 1, prelude);
    assert(feof(prelude) && !ferror(prelude));
    fclose(prelude);
    source[size] = '\0';

    JSRuntime *runtime = JS_NewRuntime();
    assert(runtime);
    JS_SetMemoryLimit(runtime, 64 * MIB);
    JSContext *ctx = JS_NewContext(runtime);
    assert(ctx);
    JSValue global = JS_GetGlobalObject(ctx);
    assert(JS_SetPropertyStr(ctx, global, "__cell_finish", JS_NewCFunction(ctx, finish, "finish", 2)) == 1);
    JS_FreeValue(ctx, global);
    JSValue setup = eval(ctx, source);
    JSValue catalog = JS_NewString(ctx, "{\"echo\":\"\"}");
    JSValue dispatch = JS_Call(ctx, setup, JS_UNDEFINED, 1, &catalog);
    assert(!JS_IsException(dispatch));
    JSValue start = JS_GetPropertyStr(ctx, dispatch, "start");
    JSValue main = eval(ctx, "(async () => { return 42; })");
    JSValue pending = JS_Call(ctx, start, JS_UNDEFINED, 1, &main);
    assert(!JS_IsException(pending));
    JSContext *job_ctx;
    int status;
    while ((status = JS_ExecutePendingJob(runtime, &job_ctx)) > 0) {}
    assert(status == 0);
    JS_FreeValue(ctx, pending);
    JS_FreeValue(ctx, main);
    JS_FreeValue(ctx, start);
    JS_FreeValue(ctx, dispatch);
    JS_FreeValue(ctx, catalog);
    JS_FreeValue(ctx, setup);
    JS_FreeContext(ctx);
    JS_FreeRuntime(runtime);
}
