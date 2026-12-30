#include <JavaScriptCore/JavaScript.h>
#include <mach/mach.h>
#include <pthread.h>
#include <sandbox.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
#include <unistd.h>

enum {
    isolationFailed = 1, invalidSource, missingMain, scriptException, invalidResult, tooLarge,
    profileLimit = 20 << 20, scriptLimit = 1 << 20, nameLimit = 1024
};

static void *monitor(void *unused) {
    (void)unused;
    for (;;) {
        task_vm_info_data_t memory;
        mach_msg_type_number_t count = TASK_VM_INFO_COUNT;
        if (task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&memory, &count) != KERN_SUCCESS ||
            count < TASK_VM_INFO_REV1_COUNT)
            _exit(isolationFailed);
        if (memory.phys_footprint > (256 << 20) || memory.resident_size > (256 << 20))
            _exit(tooLarge);
        usleep(2000);
    }
}

static JSValueRef evaluate(JSContextRef context, const char *source) {
    JSStringRef script = JSStringCreateWithUTF8CString(source);
    if (!script) return NULL;
    JSValueRef value = JSEvaluateScript(context, script, NULL, NULL, 1, NULL);
    JSStringRelease(script);
    return value;
}

int main(void) {
    alarm(5);
    for (int fd = getdtablesize() - 1; fd > STDERR_FILENO; --fd) close(fd);
    if (setrlimit(RLIMIT_CPU, &(struct rlimit){2, 2}) ||
        setrlimit(RLIMIT_CORE, &(struct rlimit){0, 0})) return isolationFailed;

    JSGlobalContextRef context = JSGlobalContextCreate(NULL);
#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    int failed = sandbox_init("(version 1)(deny default (with no-log))", 0, NULL);
#pragma clang diagnostic pop
    pthread_t watcher;
    if (failed || pthread_create(&watcher, NULL, monitor, NULL)) return isolationFailed;
    if (!evaluate(context, "globalThis.console = {log(){},warn(){},error(){},info(){},debug(){}}"))
        return isolationFailed;

    size_t capacity = nameLimit + scriptLimit + profileLimit + 3;
    char *input = malloc(capacity);
    if (!input) return tooLarge;
    size_t size = fread(input, 1, capacity, stdin);
    if (size == capacity || !feof(stdin)) return tooLarge;
    input[size] = 0;
    char *source = memchr(input, 0, size);
    if (!source || source - input > nameLimit) return invalidSource;
    source++;
    char *json = memchr(source, 0, input + size - source);
    if (!json || json - source > scriptLimit) return invalidSource;
    json++;
    if (input + size - json > profileLimit || memchr(json, 0, input + size - json)) return tooLarge;

    JSStringRef profile = JSStringCreateWithUTF8CString(json);
    JSStringRef name = JSStringCreateWithUTF8CString(input);
    if (!profile || !name) return invalidSource;
    JSValueRef config = JSValueMakeFromJSONString(context, profile);
    if (!config || !JSValueIsObject(context, config) || JSValueIsArray(context, config)) return invalidSource;
    JSValueProtect(context, config);
    JSValueRef plainObject = JSObjectGetPrototype(context, JSValueToObject(context, config, NULL));
    if (!evaluate(context, source)) return invalidSource;
    JSValueRef entry = evaluate(context, "main");
    if (!entry || !JSValueIsObject(context, entry)) return missingMain;
    JSObjectRef function = JSValueToObject(context, entry, NULL);
    if (!JSObjectIsFunction(context, function)) return missingMain;
    JSValueRef args[] = {config, JSValueMakeString(context, name)};
    JSValueRef result = JSObjectCallAsFunction(context, function, NULL, 2, args, NULL);
    if (!result) return scriptException;
    if (!JSValueIsObject(context, result) || JSValueIsArray(context, result)) return invalidResult;
    JSValueRef prototype = JSObjectGetPrototype(context, JSValueToObject(context, result, NULL));
    if (!prototype || (!JSValueIsNull(context, prototype) && !JSValueIsStrictEqual(context, prototype, plainObject)))
        return invalidResult;
    JSStringRef output = JSValueCreateJSONString(context, result, 0, NULL);
    if (!output) return invalidResult;
    if (JSStringGetLength(output) > profileLimit) return tooLarge;
    size_t bytes = JSStringGetMaximumUTF8CStringSize(output);
    char *buffer = malloc(bytes);
    if (!buffer) return tooLarge;
    size_t written = JSStringGetUTF8CString(output, buffer, bytes);
    if (!written || buffer[0] != '{') return invalidResult;
    if (written - 1 > profileLimit) return tooLarge;
    return fwrite(buffer, 1, written - 1, stdout) == written - 1 && !fflush(stdout) ? 0 : invalidResult;
}
