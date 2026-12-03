/*
 * The JVMTI agent `phonedriver launch --source` starts a debuggable app with (decision D865). Android attaches it
 * before `bindApplication`, when no class of the app can be loaded yet, so it waits for the app to prepare
 * `AndroidComposeView` and starts phonedriver's reader with that class's loader, before the first composition.
 * The agent's options are the path of the jar that holds the reader.
 */
#include <jni.h>
#include <string.h>

/*
 * The few JVMTI declarations used, by their place in the function table and the event list of the JVMTI
 * specification (functions 2, 47, 48, 57 and 122; event 56), so no JDK header is needed.
 */
#define JVMTI_VERSION_1_2 0x30010200
#define JVMTI_ENABLE 1
#define JVMTI_DISABLE 0
#define JVMTI_EVENT_CLASS_PREPARE 56
#define CALLBACKS 35

typedef jobject jthread;

typedef const struct Jvmti *jvmtiEnv;
typedef void (JNICALL *ClassPrepare)(jvmtiEnv *, JNIEnv *, jthread, jclass);
struct Jvmti {
    void *reserved1;
    int (JNICALL *SetEventNotificationMode)(jvmtiEnv *, int mode, int event, jthread);
    void *skip1[44];
    int (JNICALL *Deallocate)(jvmtiEnv *, unsigned char *);
    int (JNICALL *GetClassSignature)(jvmtiEnv *, jclass, char **signature, char **generic);
    void *skip2[8];
    int (JNICALL *GetClassLoader)(jvmtiEnv *, jclass, jobject *loader);
    void *skip3[64];
    int (JNICALL *SetEventCallbacks)(jvmtiEnv *, const void *callbacks, jint size);
};

static char *reader;
static volatile int started;

static void start(JNIEnv *env, jobject app) {
    jclass dex = (*env)->FindClass(env, "dalvik/system/DexClassLoader");
    jmethodID make = (*env)->GetMethodID(env, dex, "<init>",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/ClassLoader;)V");
    jobject loader = (*env)->NewObject(env, dex, make, (*env)->NewStringUTF(env, reader), NULL, NULL, app);
    if ((*env)->ExceptionCheck(env)) goto failed;
    jmethodID load = (*env)->GetMethodID(env, (*env)->FindClass(env, "java/lang/ClassLoader"), "loadClass",
        "(Ljava/lang/String;)Ljava/lang/Class;");
    jclass cls = (jclass)(*env)->CallObjectMethod(env, loader, load,
        (*env)->NewStringUTF(env, "dev.phonedriver.agent.ComposeReader"));
    if ((*env)->ExceptionCheck(env)) goto failed;
    jmethodID begin = (*env)->GetStaticMethodID(env, cls, "start", "(Ljava/lang/ClassLoader;)V");
    if ((*env)->ExceptionCheck(env)) goto failed;
    (*env)->CallStaticVoidMethod(env, cls, begin, app);
    if (!(*env)->ExceptionCheck(env)) return;
failed:
    (*env)->ExceptionDescribe(env);
    (*env)->ExceptionClear(env);
}

static void JNICALL prepared(jvmtiEnv *ti, JNIEnv *env, jthread thread, jclass klass) {
    (void)thread;
    if (started) return;
    char *signature = NULL;
    if ((*ti)->GetClassSignature(ti, klass, &signature, NULL) != 0) return;
    int compose = strcmp(signature, "Landroidx/compose/ui/platform/AndroidComposeView;") == 0;
    (*ti)->Deallocate(ti, (unsigned char *)signature);
    if (!compose) return;
    started = 1;
    (*ti)->SetEventNotificationMode(ti, JVMTI_DISABLE, JVMTI_EVENT_CLASS_PREPARE, NULL);
    jobject app = NULL;
    if ((*ti)->GetClassLoader(ti, klass, &app) == 0) start(env, app);
}

JNIEXPORT jint JNICALL Agent_OnAttach(JavaVM *vm, char *options, void *reserved) {
    (void)reserved;
    jvmtiEnv *ti;
    if (!options || (*vm)->GetEnv(vm, (void **)&ti, JVMTI_VERSION_1_2) != JNI_OK) return JNI_ERR;
    reader = strdup(options);
    void *callbacks[CALLBACKS] = {0};
    callbacks[JVMTI_EVENT_CLASS_PREPARE - 50] = (void *)prepared;
    if ((*ti)->SetEventCallbacks(ti, callbacks, sizeof callbacks) != 0) return JNI_ERR;
    if ((*ti)->SetEventNotificationMode(ti, JVMTI_ENABLE, JVMTI_EVENT_CLASS_PREPARE, NULL) != 0) return JNI_ERR;
    return JNI_OK;
}
