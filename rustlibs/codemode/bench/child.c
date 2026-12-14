// Linux benchmark worker for fixed fixtures and the trusted gateway prelude.
#include "quickjs.h"
#include <assert.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/audit.h>
#include <linux/filter.h>
#include <linux/seccomp.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <sys/prctl.h>
#include <sys/socket.h>
#include <sys/syscall.h>

#define MIB (1024UL * 1024)

#if defined(__x86_64__)
#define CELL_ARCH AUDIT_ARCH_X86_64
#elif defined(__aarch64__)
#define CELL_ARCH AUDIT_ARCH_AARCH64
#else
#error Unsupported benchmark architecture
#endif

#define ALLOW(name) \
    BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, __NR_##name, 0, 1), \
    BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ALLOW)

static void confine(void) {
    struct sock_filter filter[] = {
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, arch)),
        BPF_JUMP(BPF_JMP | BPF_JEQ | BPF_K, CELL_ARCH, 1, 0),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_KILL_PROCESS),
        BPF_STMT(BPF_LD | BPF_W | BPF_ABS, offsetof(struct seccomp_data, nr)),
        ALLOW(read), ALLOW(write), ALLOW(exit), ALLOW(exit_group), ALLOW(rt_sigreturn),
        ALLOW(brk), ALLOW(mmap), ALLOW(munmap), ALLOW(mremap), ALLOW(madvise),
        ALLOW(clock_gettime), ALLOW(getrandom),
        BPF_STMT(BPF_RET | BPF_K, SECCOMP_RET_ERRNO | EPERM),
    };
    struct sock_fprog program = {sizeof(filter) / sizeof(filter[0]), filter};
    assert(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) == 0);
    assert(prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &program) == 0);
}

static int finished;
static int next_id;

static void read_line(char *line, size_t capacity) {
    assert(fgets(line, capacity, stdin));
    char *end = strchr(line, '\n');
    assert(end);
    *end = '\0';
}

static JSValue finish(JSContext *ctx, JSValueConst self, int argc, JSValueConst *argv) {
    (void)self;
    assert(argc >= 2 && !finished);
    const char *result = JS_ToCString(ctx, argv[1]);
    assert(result);
    if (JS_ToBool(ctx, argv[0])) {
        puts(strstr(result, "out of memory") ? "F\t1\tmemory" : "F\t1\terror");
    } else {
        printf("F\t0\t%s\n", result);
    }
    JS_FreeCString(ctx, result);
    finished = 1;
    return JS_UNDEFINED;
}

static JSValue start_tool(JSContext *ctx, JSValueConst self, int argc, JSValueConst *argv) {
    (void)self;
    assert(argc == 2);
    const char *name = JS_ToCString(ctx, argv[0]);
    const char *input = JS_ToCString(ctx, argv[1]);
    assert(name && input);
    printf("T\t%d\t%s\t%s\n", ++next_id, name, input);
    JS_FreeCString(ctx, input);
    JS_FreeCString(ctx, name);
    return JS_NewInt32(ctx, next_id);
}

static JSValue list_tools(JSContext *ctx, JSValueConst self, int argc, JSValueConst *argv) {
    (void)self;
    (void)argc;
    (void)argv;
    puts("L");
    char line[4097];
    read_line(line, sizeof(line));
    return JS_NewString(ctx, line);
}

static JSValue eval(JSContext *ctx, const char *source) {
    JSValue result = JS_Eval(ctx, source, strlen(source), "<fixture>", JS_EVAL_TYPE_GLOBAL);
    assert(!JS_IsException(result));
    return result;
}

int main(int argc, char **argv) {
    assert(argc == 2 || (argc == 3 && strcmp(argv[2], "64") == 0));
    const rlim_t address_bytes = (argc == 3 ? 64 : 96) * MIB;
    const struct rlimit limit = {address_bytes, address_bytes};
    assert(setrlimit(RLIMIT_AS, &limit) == 0);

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

    assert(setvbuf(stdin, NULL, _IONBF, 0) == 0);
    assert(setvbuf(stdout, NULL, _IONBF, 0) == 0);
    confine();
    char request[16];
    assert(fgets(request, sizeof(request), stdin));
    if (strcmp(request, "limit\n") == 0) {
        errno = 0;
        void *block = malloc(128 * MIB);
        assert(!block && errno == ENOMEM);
        puts("ENOMEM");
        return 0;
    }
    if (strcmp(request, "confine\n") == 0) {
        assert(open(argv[1], O_RDONLY | O_CLOEXEC) == -1 && errno == EPERM);
        assert(socket(AF_INET, SOCK_STREAM, 0) == -1 && errno == EPERM);
        puts("EPERM");
        return 0;
    }
    if (strcmp(request, "heap\n") == 0) {
        JSValue result = eval(ctx, "new Uint8Array(60 * 1024 * 1024).byteLength === 60 * 1024 * 1024");
        assert(JS_ToBool(ctx, result) == 1);
        JS_FreeValue(ctx, result);
        const char over[] = "const a = new Uint8Array(33 * 1024 * 1024);"
                            "const b = new Uint8Array(33 * 1024 * 1024); a.byteLength + b.byteLength";
        result = JS_Eval(ctx, over, sizeof(over) - 1, "<heap fixture>", JS_EVAL_TYPE_GLOBAL);
        assert(JS_IsException(result));
        JSValue exception = JS_GetException(ctx);
        const char *message = JS_ToCString(ctx, exception);
        assert(message && strstr(message, "out of memory"));
        JS_FreeCString(ctx, message);
        JS_FreeValue(ctx, exception);
        JS_FreeContext(ctx);
        JS_FreeRuntime(runtime);
        puts("heap capped");
        return 0;
    }
    const char *fixture;
    if (strcmp(request, "return\n") == 0) {
        fixture = "(async () => { return 42; })";
    } else if (strcmp(request, "parallel\n") == 0 || strcmp(request, "cancel\n") == 0) {
        fixture = "(async () => {"
                  "if (!ALL_TOOLS.some(tool => tool.name === 'echo')) throw Error('catalog');"
                  "const [a, b] = await Promise.all([tools.echo(40), tools.echo(2)]);"
                  "return a + b; })";
    } else if (strcmp(request, "mem62\n") == 0) {
        // Match the near-cap allocation in TestCodeCellHardMemoryLimit.
        fixture = "(async () => {"
                  "const bytes = new Uint8Array(62 * 1024 * 1024);"
                  "for (let i = 0; i < bytes.length; i += 4096) bytes[i] = 1;"
                  "return bytes.byteLength; })";
    } else {
        assert(strcmp(request, "oversize\n") == 0);
        fixture = "(async () => { return 'x'.repeat(8192); })";
    }

    JSValue global = JS_GetGlobalObject(ctx);
    assert(JS_SetPropertyStr(ctx, global, "__cell_finish", JS_NewCFunction(ctx, finish, "finish", 2)) == 1);
    assert(JS_SetPropertyStr(ctx, global, "__cell_start", JS_NewCFunction(ctx, start_tool, "start_tool", 2)) == 1);
    assert(JS_SetPropertyStr(ctx, global, "__cell_list", JS_NewCFunction(ctx, list_tools, "list_tools", 0)) == 1);
    JS_FreeValue(ctx, global);
    JSValue setup = eval(ctx, source);
    char line[4097];
    read_line(line, sizeof(line));
    JSValue catalog = JS_NewString(ctx, line);
    JSValue dispatch = JS_Call(ctx, setup, JS_UNDEFINED, 1, &catalog);
    assert(!JS_IsException(dispatch));
    JSValue start = JS_GetPropertyStr(ctx, dispatch, "start");
    JSValue resume = JS_GetPropertyStr(ctx, dispatch, "resume");
    JSValue main = eval(ctx, fixture);
    JSValue pending = JS_Call(ctx, start, JS_UNDEFINED, 1, &main);
    assert(!JS_IsException(pending));
    while (!finished) {
        JSContext *job_ctx;
        int status;
        while ((status = JS_ExecutePendingJob(runtime, &job_ctx)) > 0) {}
        assert(status == 0);
        if (finished) break;
        read_line(line, sizeof(line));
        char *payload;
        long id = strtol(line, &payload, 10);
        assert(id > 0 && id <= next_id && *payload == '\t');
        JSValue args[] = {JS_NewInt32(ctx, id), JS_FALSE, JS_NewString(ctx, payload + 1)};
        JSValue result = JS_Call(ctx, resume, JS_UNDEFINED, 3, args);
        assert(!JS_IsException(result));
        JS_FreeValue(ctx, result);
        JS_FreeValue(ctx, args[2]);
    }
    JS_FreeValue(ctx, pending);
    JS_FreeValue(ctx, main);
    JS_FreeValue(ctx, start);
    JS_FreeValue(ctx, resume);
    JS_FreeValue(ctx, dispatch);
    JS_FreeValue(ctx, catalog);
    JS_FreeValue(ctx, setup);
    JS_FreeContext(ctx);
    JS_FreeRuntime(runtime);
}
