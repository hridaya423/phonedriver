// simio: touches for one booted iOS Simulator, sent through the Simulator's own HID port instead of XCTest
// (decision D93). phonedriver compiles it with Xcode's clang on first use and talks to it over stdin and stdout.
//
//   simio <udid> <developer dir> touch
//   simio <udid> <developer dir> frames <pixels per point>
// The device is looked up in the set at $SIMIO_DEVICE_SET when it is set, otherwise in the default set.
//
// It prints {"ok":true,...} once it holds the device, or {"ok":false,"error":...} and exits. In touch mode the
// first reply also says whether the accessibility translator answers ("axp":true, or false and "why"), whether
// HID keyboard input is supported ("keyboard":true|false), the screen's size in points and its scale, and what the
// device type says of itself: "family" (1 iPhone, 2 iPad) and "home_button" (MobileGestalt's HomeButtonType: 2 is
// none, a home indicator instead).
// touch: each line on stdin is a request and gets one line of reply, carrying the request's "id" when it has one:
//   {"op":"touch","path":[{"x":10,"y":20,"t_ms":0},...]}  one finger, in portrait points, down at the first point,
//                                                          moved through the others at their times, up at the last.
//   {"op":"button","name":"home"|"lock"}                   the hardware button, pressed and released.
//   {"op":"tree"}                                          the frontmost app's accessibility tree, as
//                                                          {"app":{"bundle_id","pid"},"nodes":[{"p":parent index,
//                                                          "t":element type,"r":role,"l":label,"v":value,"i":id,
//                                                          "h":placeholder,"b":[x,y,w,h],"e","s","f":enabled,
//                                                          selected, focused,"k":traits,"w":the window's number,
//                                                          "a":[x,y] activation point,"cs":[w,h] a scroll
//                                                          view's content size}],
//                                                          "cut": the walk stopped at 4,000 nodes or 80 levels,
//                                                          "unlisted": a hit test found what the walk left out}
//                                                          A bar the walk finds empty holds what hit tests across
//                                                          its middle find in it.
//   {"op":"front"}                                         {"app":{"bundle_id","pid"}}: the frontmost app alone,
//                                                          one attribute read where a tree reads every element
//   {"op":"banner","x":200,"y":70}                         {"covered","frame":[x,y,w,h]}: whether a notification
//                                                          banner covers the point, and its card
//   {"op":"hit","x":200,"y":400}                           {"frame":[x,y,w,h]?}: the element a hit test finds there
//   {"op":"status_bar"}                                    {"bottom","items"}: where SpringBoard's status bar ends, from
//                                                          its elements found across the top of the screen held upright
//   {"op":"screenshot"}                                    {"w","h","png_b64"}: the screen at one pixel per point.
//   {"op":"keys","keys":[[usage,modifiers],...]}           USB keyboard usages pressed and released in turn, with
//                                                          modifiers 1 Shift and 2 Command held around them. The
//                                                          reply never repeats what was typed. A hardware keyboard
//                                                          is attached for them and detached after, so the software
//                                                          keyboard shows again; with "hold":true it stays attached
//                                                          for the next keys.
//   {"op":"release_keys"}                                  {}: detaches a keyboard "hold" left attached.
//   {"op":"set_value","app":bundle id,"frame":[x,y,w,h],   {"took": whether the value was set}: a text field's value
//     "value":..,"identifier","label","secure"}            on that app's own element (the last three as it was read).
//                                                          "untold": the element is one whose app a set does not tell.
// frames: a line {"w":..,"h":..,"y":"<base64>"} with the screen's luma, scaled down by averaging, each time the
// Simulator's screen buffer is written, at most every 16 ms, and {"locked":true|false} first and whenever
// SpringBoard's lock state changes. It exits when phonedriver or the Simulator stops.
//
// SimulatorKit and CoreSimulator are private frameworks with no headers, so every class is looked up by name and
// every method is sent through objc_msgSend. The Indigo message layout is the one idb documents
// (github.com/facebook/idb, PrivateHeaders/SimulatorApp/Indigo.h, MIT).

#import <Foundation/Foundation.h>
#import <CoreGraphics/CoreGraphics.h>
#import <IOSurface/IOSurface.h>
#import <ImageIO/ImageIO.h>
#import <dlfcn.h>
#import <mach/mach_time.h>
#import <objc/message.h>
#import <objc/runtime.h>

#import "Json.h"

typedef void *(*PUMouseMessage)(CGPoint *, CGPoint *, int, int, BOOL);

static const int PUTargetDigitizer = 0x32;
static const int PUDown = 1, PUUp = 2;
// sizeof(IndigoPayload) and sizeof(IndigoMessage) + sizeof(IndigoPayload) in Indigo.h's packed layout.
static const size_t PUPayloadSize = 0x90, PUTouchMessageSize = 0x140;
static const size_t PUTouchSize = 0x70;

typedef void *(*PUButtonMessage)(int, int, int);
typedef void *(*PUKeyboardMessage)(uint32_t, uint32_t);

static id PUClient;
static id PUSimDevice;
static PUMouseMessage PUMouse;
static PUButtonMessage PUButton;
static PUKeyboardMessage PUKeyboard;
static CGSize PUPixels;
static double PUScale;

static void PUReply(NSDictionary *reply)
{
    NSData *data = reply ? PUJSON(reply) : nil;
    if (!data) {
        NSMutableDictionary *failure = [@{@"ok": @NO, @"error": @"the reply could not be encoded"} mutableCopy];
        if ([reply isKindOfClass:NSDictionary.class] && [reply[@"id"] isKindOfClass:NSNumber.class]) failure[@"id"] = reply[@"id"];
        data = PUJSON(failure);
    }
    fwrite(data.bytes, 1, data.length, stdout);
    fputc('\n', stdout);
    fflush(stdout);
}

static void PUFail(NSString *error)
{
    PUReply(@{@"ok": @NO, @"error": error});
    exit(1);
}

static id PUSend(id target, const char *selector)
{
    return ((id (*)(id, SEL))objc_msgSend)(target, sel_registerName(selector));
}

// Xcode 27 keeps SimulatorKit in SharedFrameworks; Xcode 16 kept it in the developer dir's PrivateFrameworks.
static void *PUOpenSimulatorKit(NSString *developer)
{
    NSArray *paths = @[
        [developer stringByAppendingPathComponent:@"../SharedFrameworks/SimulatorKit.framework/SimulatorKit"],
        [developer stringByAppendingPathComponent:@"Library/PrivateFrameworks/SimulatorKit.framework/SimulatorKit"],
    ];
    for (NSString *path in paths) {
        void *handle = dlopen(path.stringByStandardizingPath.fileSystemRepresentation, RTLD_NOW);
        if (handle) return handle;
    }
    return NULL;
}

static id PUDevice(NSString *udid, NSString *developer)
{
    if (!dlopen("/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator", RTLD_NOW)) {
        PUFail([NSString stringWithFormat:@"cannot load CoreSimulator: %s", dlerror()]);
    }
    NSError *error = nil;
    id context = ((id (*)(id, SEL, id, NSError **))objc_msgSend)(
        NSClassFromString(@"SimServiceContext"), sel_registerName("sharedServiceContextForDeveloperDir:error:"),
        developer, &error);
    if (!context) PUFail([NSString stringWithFormat:@"no CoreSimulator service: %@", error]);
    const char *path = getenv("SIMIO_DEVICE_SET");
    id set = path ? ((id (*)(id, SEL, id, NSError **))objc_msgSend)(context, sel_registerName("deviceSetWithPath:error:"),
                                                                    @(path), &error)
                  : ((id (*)(id, SEL, NSError **))objc_msgSend)(context, sel_registerName("defaultDeviceSetWithError:"),
                                                                &error);
    if (!set) PUFail([NSString stringWithFormat:@"no device set: %@", error]);
    NSUUID *uuid = [[NSUUID alloc] initWithUUIDString:udid];
    id device = uuid ? [PUSend(set, "devicesByUDID") objectForKey:uuid] : nil;
    if (!device) PUFail([NSString stringWithFormat:@"no Simulator %@", udid]);
    PUSimDevice = device;
    return device;
}

static void PUWrite(void *base, size_t offset, const void *value, size_t size)
{
    memcpy((uint8_t *)base + offset, value, size);
}

// One touch event, as idb's touchMessage builds it: SimulatorKit makes the digitizer payload, which is copied into
// a two-payload touch message with the coordinates written in.
static void *PUTouchMessage(CGPoint ratio, int direction)
{
    CGPoint point = ratio;
    uint8_t *source = PUMouse(&point, NULL, PUTargetDigitizer, direction, NO);
    PUWrite(source, 0x3C, &ratio.x, sizeof(double));
    PUWrite(source, 0x44, &ratio.y, sizeof(double));
    uint8_t *message = calloc(1, PUTouchMessageSize);
    uint32_t inner = (uint32_t)PUPayloadSize, kind = 0xB;
    uint64_t now = mach_absolute_time();
    PUWrite(message, 0x18, &inner, sizeof inner);
    message[0x1C] = 2;
    PUWrite(message, 0x20, &kind, sizeof kind);
    PUWrite(message, 0x24, &now, sizeof now);
    memcpy(message + 0x30, source + 0x30, PUTouchSize);
    free(source);
    memcpy(message + 0x20 + PUPayloadSize, message + 0x20, PUPayloadSize);
    uint32_t one = 1, two = 2;
    PUWrite(message, 0x30 + PUPayloadSize, &one, sizeof one);
    PUWrite(message, 0x34 + PUPayloadSize, &two, sizeof two);
    return message;
}

static NSString *PUDeliver(void *message)
{
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block NSString *failure = nil;
    ((void (*)(id, SEL, void *, BOOL, dispatch_queue_t, void (^)(NSError *)))objc_msgSend)(
        PUClient, sel_registerName("sendWithMessage:freeWhenDone:completionQueue:completion:"), message, YES,
        dispatch_get_global_queue(QOS_CLASS_USER_INTERACTIVE, 0), ^(NSError *error) {
            if (error) failure = error.localizedDescription;
            dispatch_semaphore_signal(done);
        });
    if (dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC)) != 0) {
        return @"the Simulator did not take the touch within 5 s";
    }
    return failure;
}

static NSDictionary *PUTouch(NSArray *path)
{
    if (![path isKindOfClass:NSArray.class] || path.count == 0) return @{@"ok": @NO, @"error": @"path is empty"};
    uint64_t start = mach_absolute_time();
    mach_timebase_info_data_t base;
    mach_timebase_info(&base);
    CGPoint last = CGPointMake(NAN, NAN);
    double lastT = NAN;
    for (NSUInteger i = 0; i < path.count; i++) {
        NSDictionary *p = path[i];
        double x = [p[@"x"] doubleValue], y = [p[@"y"] doubleValue], t = [p[@"t_ms"] doubleValue];
        mach_wait_until(start + (uint64_t)(t * 1e6 * base.denom / base.numer));
        CGPoint ratio = CGPointMake(x * PUScale / PUPixels.width, y * PUScale / PUPixels.height);
        NSString *failure = nil;
        // A point held still is sent again, though UIKit does not count it as a move (a scroll that must stop sends
        // its held points half a point apart, D300); a tap's lift at the same moment and place as its press is not a
        // move.
        if (!(CGPointEqualToPoint(ratio, last) && t == lastT)) failure = PUDeliver(PUTouchMessage(ratio, PUDown));
        if (!failure && i + 1 == path.count) failure = PUDeliver(PUTouchMessage(ratio, PUUp));
        if (failure) return @{@"ok": @NO, @"error": failure};
        last = ratio;
        lastT = t;
    }
    return @{@"ok": @YES};
}

static uint64_t PUNowMs(void)
{
    return clock_gettime_nsec_np(CLOCK_UPTIME_RAW) / 1000000;
}

static id PUTranslator;
static dispatch_queue_t PUAXQueue;

static id PUAskDevice(id request)
{
    __block id response = nil;
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    ((void (*)(id, SEL, id, dispatch_queue_t, void (^)(id)))objc_msgSend)(
        PUSimDevice, sel_registerName("sendAccessibilityRequestAsync:completionQueue:completionHandler:"), request,
        PUAXQueue, ^(id r) {
            response = r;
            dispatch_semaphore_signal(done);
        });
    dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 5 * NSEC_PER_SEC));
    return response;
}

@interface PUBridge : NSObject
@end

@implementation PUBridge
- (id)accessibilityTranslationDelegateBridgeCallbackWithToken:(NSString *)token
{
    return ^id(id request) { return PUAskDevice(request); };
}
- (CGRect)accessibilityTranslationConvertPlatformFrameToSystem:(CGRect)rect withToken:(NSString *)token
{
    return rect;
}
- (id)accessibilityTranslationRootParentWithToken:(NSString *)token
{
    return nil;
}
@end

// AccessibilityPlatformTranslation is private and changes with the system. Says what is missing, or nil when the
// classes and selectors the tree read sends are all there.
static NSString *PUSetupTranslator(void)
{
    if (!dlopen("/System/Library/PrivateFrameworks/AccessibilityPlatformTranslation.framework/"
                "AccessibilityPlatformTranslation", RTLD_NOW)) {
        return [NSString stringWithFormat:@"cannot load AccessibilityPlatformTranslation: %s", dlerror()];
    }
    Class translator = NSClassFromString(@"AXPTranslator"), request = NSClassFromString(@"AXPTranslatorRequest");
    if (!translator || !request) return @"AccessibilityPlatformTranslation has no AXPTranslator or AXPTranslatorRequest";
    NSArray *translatorSelectors = @[@"sharedInstance"];
    NSArray *instanceSelectors = @[@"frontmostApplicationWithDisplayId:bridgeDelegateToken:", @"setBridgeTokenDelegate:"];
    NSArray *requestSelectors = @[@"requestWithTranslation:"];
    for (NSString *name in translatorSelectors) {
        if (![translator respondsToSelector:NSSelectorFromString(name)]) return [@"AXPTranslator lacks +" stringByAppendingString:name];
    }
    for (NSString *name in instanceSelectors) {
        if (![translator instancesRespondToSelector:NSSelectorFromString(name)]) return [@"AXPTranslator lacks -" stringByAppendingString:name];
    }
    for (NSString *name in requestSelectors) {
        if (![request respondsToSelector:NSSelectorFromString(name)]) return [@"AXPTranslatorRequest lacks +" stringByAppendingString:name];
    }
    for (NSString *name in @[@"setRequestType:", @"setParameters:"]) {
        if (![request instancesRespondToSelector:NSSelectorFromString(name)]) return [@"AXPTranslatorRequest lacks -" stringByAppendingString:name];
    }
    if (![PUSimDevice respondsToSelector:sel_registerName("sendAccessibilityRequestAsync:completionQueue:completionHandler:")]) {
        return @"this CoreSimulator's SimDevice cannot take accessibility requests";
    }
    PUAXQueue = dispatch_queue_create("dev.phonedriver.simio.ax", DISPATCH_QUEUE_SERIAL);
    PUTranslator = PUSend(translator, "sharedInstance");
    static PUBridge *bridge;
    bridge = [PUBridge new];
    [PUTranslator setValue:bridge forKey:@"bridgeTokenDelegate"];
    return nil;
}

static NSDictionary *PUAXAttributesOf(id translation, NSString *token, NSArray *attributes)
{
    [translation setValue:token forKey:@"bridgeDelegateToken"];
    id request = ((id (*)(id, SEL, id))objc_msgSend)(NSClassFromString(@"AXPTranslatorRequest"),
                                                      sel_registerName("requestWithTranslation:"), translation);
    ((void (*)(id, SEL, unsigned long long))objc_msgSend)(request, sel_registerName("setRequestType:"), 5);
    [request setValue:@{@"attributes": attributes} forKey:@"parameters"];
    id response = PUAskDevice(request);
    id data = response ? PUSend(response, "resultData") : nil;
    return [data isKindOfClass:NSDictionary.class] ? data : nil;
}

// 61 element type, 33 label, 53 value, 25 identifier, 21 frame, 27 enabled, 30 selected, 28 focused, 42 placeholder,
// 8 children, 6 bundle ID, 45 role, 1 activation point, 77 traits, 12 window number, 127 a scroll view's content size.
// The bundle ID is kept from the application's own element alone, so every element under it is read without it.
static NSDictionary *PUAXAttributes(id translation, NSString *token, BOOL application)
{
    if (application) {
        return PUAXAttributesOf(translation, token,
                                @[@61, @33, @53, @25, @21, @27, @30, @28, @42, @8, @6, @45, @1, @77, @12, @127]);
    }
    return PUAXAttributesOf(translation, token,
                            @[@61, @33, @53, @25, @21, @27, @30, @28, @42, @8, @45, @1, @77, @12, @127]);
}

static NSString *PUText(id value)
{
    if (!value || value == NSNull.null) return nil;
    NSString *text = [value isKindOfClass:NSString.class] ? value : [value description];
    return text.length ? text : nil;
}

static void PUWalkTree(id translation, NSString *token, NSInteger parent, NSInteger depth, NSMutableArray *nodes,
                       NSMutableSet *seen, NSString **bundle, BOOL *cut)
{
    if (nodes.count >= 4000 || depth > 80) {
        *cut = YES;
        return;
    }
    NSDictionary *a = PUAXAttributes(translation, token, parent < 0);
    if (!a) return;
    NSMutableDictionary *n = [NSMutableDictionary dictionaryWithCapacity:14];
    n[@"p"] = @(parent);
    n[@"t"] = @([a[@61] integerValue]);
    n[@"r"] = @([a[@45] integerValue]);
    if (PUText(a[@33])) n[@"l"] = PUText(a[@33]);
    if (PUText(a[@53])) n[@"v"] = PUText(a[@53]);
    if (PUText(a[@25])) n[@"i"] = PUText(a[@25]);
    if (PUText(a[@42])) n[@"h"] = PUText(a[@42]);
    CGRect f = [a[@21] respondsToSelector:@selector(rectValue)] ? [a[@21] rectValue] : CGRectZero;
    n[@"b"] = @[@(f.origin.x), @(f.origin.y), @(f.size.width), @(f.size.height)];
    n[@"e"] = @([a[@27] integerValue] != 0);
    n[@"s"] = @([a[@30] integerValue] != 0);
    n[@"f"] = @([a[@28] integerValue] != 0);
    n[@"k"] = a[@77] ?: @0;
    n[@"w"] = a[@12] ?: @0;
    if ([a[@1] respondsToSelector:@selector(pointValue)]) {
        CGPoint at = [a[@1] pointValue];
        n[@"a"] = @[@(at.x), @(at.y)];
    }
    if ([a[@127] respondsToSelector:@selector(sizeValue)]) {
        CGSize content = [a[@127] sizeValue];
        if (content.width > 0 && content.height > 0) n[@"cs"] = @[@(content.width), @(content.height)];
    }
    if (parent < 0 && bundle) *bundle = PUText(a[@6]);
    NSInteger index = (NSInteger)nodes.count;
    [nodes addObject:n];
    NSArray *children = [a[@8] isKindOfClass:NSArray.class] ? a[@8] : nil;
    for (id child in children) {
        NSNumber *identity = @([child hash]);
        if ([seen containsObject:identity]) continue;
        [seen addObject:identity];
        PUWalkTree(child, token, index, depth + 1, nodes, seen, bundle, cut);
    }
}

static BOOL PUListed(NSArray *nodes, CGRect f)
{
    for (NSDictionary *n in nodes) {
        NSArray *b = n[@"b"];
        if (fabs([b[0] doubleValue] - f.origin.x) < 1 && fabs([b[1] doubleValue] - f.origin.y) < 1 &&
            fabs([b[2] doubleValue] - f.size.width) < 1 && fabs([b[3] doubleValue] - f.size.height) < 1) {
            return YES;
        }
    }
    return NO;
}

// A navigation bar, tab bar or toolbar the walk finds with nothing in it can still hold controls a hit test finds: an
// `inputAccessoryView`'s Done (iOS 27.0 Simulator). Hit tests 20 points apart, less than half a tap target, across the
// bar's middle add each element of the bar's own window that lies in it. One of another window that the walk did not
// list sets `unlisted`: under a SwiftUI keyboard toolbar the walk left out the app's tab bar (iOS 27.0).
static void PUFillBar(NSUInteger bar, NSString *token, NSMutableArray *nodes, NSMutableSet *seen, BOOL *cut,
                      BOOL *unlisted)
{
    SEL hitTest = sel_registerName("objectAtPoint:displayId:bridgeDelegateToken:");
    if (![PUTranslator respondsToSelector:hitTest]) return;
    NSArray *b = nodes[bar][@"b"];
    CGRect in = CGRectMake([b[0] doubleValue], [b[1] doubleValue], [b[2] doubleValue], [b[3] doubleValue]);
    NSNumber *window = nodes[bar][@"w"];
    // A hit test finds a control from just outside it too, so the same one answers more than once.
    NSMutableSet *added = [NSMutableSet set];
    for (CGFloat x = CGRectGetMinX(in) + 10; x < CGRectGetMaxX(in); x += 20) {
        id hit = ((id (*)(id, SEL, CGPoint, unsigned, id))objc_msgSend)(
            PUTranslator, hitTest, CGPointMake(x, CGRectGetMidY(in)), 0, token);
        // The window and the frame say whether this is a control of the bar to add, and most hits are the bar itself
        // or a control already added: the rest of the element's attributes are read once, by the walk that adds it.
        NSDictionary *a = hit ? PUAXAttributesOf(hit, token, @[@12, @21]) : nil;
        if (!a || ![a[@21] respondsToSelector:@selector(rectValue)]) continue;
        CGRect f = [a[@21] rectValue];
        if (![window isEqual:a[@12]]) {
            if (!CGRectIsEmpty(f) && !PUListed(nodes, f)) *unlisted = YES;
            continue;
        }
        NSValue *frame = [NSValue valueWithRect:f];
        if (CGRectIsEmpty(f) || !CGRectContainsRect(CGRectInset(in, -2, -2), f) || CGRectEqualToRect(f, in) ||
            [added containsObject:frame]) continue;
        [added addObject:frame];
        PUWalkTree(hit, token, (NSInteger)bar, 1, nodes, seen, NULL, cut);
        x = MAX(x, CGRectGetMaxX(f) - 10);
    }
}

// The frontmost application. The first read after the Simulator booted can find none yet.
static id PUFrontApp(NSString *token)
{
    id app = nil;
    uint64_t deadline = PUNowMs() + 3000;
    while (!app && PUNowMs() < deadline) {
        app = ((id (*)(id, SEL, unsigned, id))objc_msgSend)(
            PUTranslator, sel_registerName("frontmostApplicationWithDisplayId:bridgeDelegateToken:"), 0, token);
        if (!app) usleep(50000);
    }
    return app;
}

// Which app is in front, from its application element alone: a tree read walks every element to say the same.
static NSDictionary *PUFront(void)
{
    if (!PUTranslator) return @{@"ok": @NO, @"error": @"the accessibility translator is not available"};
    NSString *token = [NSUUID UUID].UUIDString;
    id app = PUFrontApp(token);
    if (!app) return @{@"ok": @NO, @"error": @"the Simulator reports no frontmost application"};
    NSDictionary *a = PUAXAttributesOf(app, token, @[@6]);
    if (!a) return @{@"ok": @NO, @"error": @"the frontmost application answered no attributes"};
    int pid = ((int (*)(id, SEL))objc_msgSend)(app, sel_registerName("pid"));
    return @{@"ok": @YES, @"app": @{@"bundle_id": PUText(a[@6]) ?: @"", @"pid": @(pid)}};
}

// The frontmost app's tree.
static NSDictionary *PUTree(void)
{
    if (!PUTranslator) return @{@"ok": @NO, @"error": @"the accessibility translator is not available"};
    NSString *token = [NSUUID UUID].UUIDString;
    id app = PUFrontApp(token);
    if (!app) return @{@"ok": @NO, @"error": @"the Simulator reports no frontmost application"};
    NSMutableArray *nodes = [NSMutableArray array];
    NSString *bundle = nil;
    BOOL cut = NO;
    NSMutableSet *seen = [NSMutableSet set];
    PUWalkTree(app, token, -1, 0, nodes, seen, &bundle, &cut);
    if (nodes.count == 0) return @{@"ok": @NO, @"error": @"the frontmost application answered no attributes"};
    NSMutableIndexSet *parents = [NSMutableIndexSet indexSet];
    for (NSDictionary *n in nodes) {
        if ([n[@"p"] integerValue] >= 0) [parents addIndex:[n[@"p"] unsignedIntegerValue]];
    }
    NSUInteger walked = nodes.count;
    BOOL unlisted = NO;
    for (NSUInteger i = 1; i < walked; i++) {
        NSInteger type = [nodes[i][@"t"] integerValue];
        // 21, 22 and 24 are XCUIElementTypeNavigationBar, TabBar and Toolbar.
        if ((type == 21 || type == 22 || type == 24) && ![parents containsIndex:i]) {
            PUFillBar(i, token, nodes, seen, &cut, &unlisted);
        }
    }
    int pid = ((int (*)(id, SEL))objc_msgSend)(app, sel_registerName("pid"));
    return @{@"ok": @YES, @"app": @{@"bundle_id": bundle ?: @"", @"pid": @(pid)}, @"nodes": nodes, @"cut": @(cut),
             @"unlisted": @(unlisted)};
}

// A notification banner is SpringBoard's and lies over whatever app is in front; the translator's hit test finds the
// banner itself (iOS 27.0 Simulator: 2 to 15 ms, 43 ms for the first after a launch), where only XCTest was asked,
// whose runner takes about 10 s to start. With no app in front the translator is not up, and a miss would prove nothing.
static NSDictionary *PUBanner(NSDictionary *request)
{
    SEL hitTest = sel_registerName("objectAtPoint:displayId:bridgeDelegateToken:");
    if (!PUTranslator || ![PUTranslator respondsToSelector:hitTest]) {
        return @{@"ok": @NO, @"error": @"AXPTranslator lacks -objectAtPoint:displayId:bridgeDelegateToken:"};
    }
    NSNumber *x = request[@"x"], *y = request[@"y"];
    if (![x isKindOfClass:NSNumber.class] || ![y isKindOfClass:NSNumber.class]) {
        return @{@"ok": @NO, @"error": @"banner takes x and y"};
    }
    NSString *token = [NSUUID UUID].UUIDString;
    id front = ((id (*)(id, SEL, unsigned, id))objc_msgSend)(
        PUTranslator, sel_registerName("frontmostApplicationWithDisplayId:bridgeDelegateToken:"), 0, token);
    if (!front) return @{@"ok": @NO, @"error": @"the Simulator reports no frontmost application"};
    id hit = ((id (*)(id, SEL, CGPoint, unsigned, id))objc_msgSend)(
        PUTranslator, hitTest, CGPointMake(x.doubleValue, y.doubleValue), 0, token);
    NSDictionary *a = hit ? PUAXAttributesOf(hit, token, @[@25, @21]) : nil;
    if (hit && !a) return @{@"ok": @NO, @"error": @"the element under the point answered no attributes"};
    if (![PUText(a[@25]) isEqual:@"NotificationShortLookView"]) return @{@"ok": @YES, @"covered": @NO};
    if (![a[@21] respondsToSelector:@selector(rectValue)]) {
        return @{@"ok": @NO, @"error": @"the banner answered no frame"};
    }
    CGRect f = [a[@21] rectValue];
    return @{@"ok": @YES, @"covered": @YES,
             @"frame": @[@(f.origin.x), @(f.origin.y), @(f.size.width), @(f.size.height)]};
}

// The frame of the element of the frontmost app's screen a hit test finds at a point; no frame when it finds none.
static NSDictionary *PUHit(NSDictionary *request)
{
    SEL hitTest = sel_registerName("objectAtPoint:displayId:bridgeDelegateToken:");
    if (!PUTranslator || ![PUTranslator respondsToSelector:hitTest]) {
        return @{@"ok": @NO, @"error": @"AXPTranslator lacks -objectAtPoint:displayId:bridgeDelegateToken:"};
    }
    NSNumber *x = request[@"x"], *y = request[@"y"];
    if (![x isKindOfClass:NSNumber.class] || ![y isKindOfClass:NSNumber.class]) {
        return @{@"ok": @NO, @"error": @"hit takes x and y"};
    }
    NSString *token = [NSUUID UUID].UUIDString;
    id front = ((id (*)(id, SEL, unsigned, id))objc_msgSend)(
        PUTranslator, sel_registerName("frontmostApplicationWithDisplayId:bridgeDelegateToken:"), 0, token);
    if (!front) return @{@"ok": @YES};
    id hit = ((id (*)(id, SEL, CGPoint, unsigned, id))objc_msgSend)(
        PUTranslator, hitTest, CGPointMake(x.doubleValue, y.doubleValue), 0, token);
    NSDictionary *a = hit ? PUAXAttributesOf(hit, token, @[@21]) : nil;
    if (!a || ![a[@21] respondsToSelector:@selector(rectValue)]) return @{@"ok": @YES};
    CGRect f = [a[@21] rectValue];
    return @{@"ok": @YES, @"frame": @[@(f.origin.x), @(f.origin.y), @(f.size.width), @(f.size.height)]};
}

// SpringBoard's status bar: the elements with the status bar trait that a hit test finds 30, 60 and 90 points in from
// each side (where the clock and the battery sit: the clock at x 50 to 98 on an iPhone 17 Pro, 25 to 65 on an iPad
// Pro 11-inch), row by row down the top 52 points of the screen held upright until a row below them finds none, and
// where the lowest ends. SpringBoard's own tree, read by its pid, held them on the iPhone Simulator and not on the
// iPad one (iOS 26.5); a hit test at the clock found it on both.
static NSDictionary *PUStatusBar(void)
{
    SEL hitTest = sel_registerName("objectAtPoint:displayId:bridgeDelegateToken:");
    if (!PUTranslator || ![PUTranslator respondsToSelector:hitTest]) {
        return @{@"ok": @NO, @"error": @"AXPTranslator lacks -objectAtPoint:displayId:bridgeDelegateToken:"};
    }
    NSString *token = [NSUUID UUID].UUIDString;
    CGFloat width = MIN(PUPixels.width, PUPixels.height) / PUScale;
    CGFloat bottom = 0;
    NSMutableSet *seen = [NSMutableSet set];
    for (CGFloat y = 4; y <= 52; y += 8) {
        NSUInteger before = seen.count;
        BOOL row = NO;
        for (NSInteger i = 0; i < 6; i++) {
            CGFloat in = 30 * (i % 3 + 1);
            CGPoint at = CGPointMake(i < 3 ? in : width - in, y);
            id hit = ((id (*)(id, SEL, CGPoint, unsigned, id))objc_msgSend)(PUTranslator, hitTest, at, 0, token);
            NSDictionary *a = hit ? PUAXAttributesOf(hit, token, @[@77, @21]) : nil;
            if (!a || !([a[@77] unsignedLongLongValue] & (1ULL << 23))) continue;
            if (![a[@21] respondsToSelector:@selector(rectValue)]) continue;
            row = YES;
            CGRect f = [a[@21] rectValue];
            NSValue *key = [NSValue valueWithRect:f];
            if ([seen containsObject:key]) continue;
            [seen addObject:key];
            bottom = MAX(bottom, CGRectGetMaxY(f));
        }
        if (before > 0 && !row) break;
    }
    return @{@"ok": @YES, @"bottom": @(bottom), @"items": @(seen.count)};
}

// Sets a text field's value on the app's own accessibility element, so nothing is typed that an app coming up
// meanwhile could receive (decision D625). Only while `app` is frontmost, on the element a hit test finds at the
// middle of `frame`, when that element is of the frontmost process (a web page's field is of WebKit's, and takes a
// value without keeping it) and is where and what the field was read as. The value is never sent back.
static NSDictionary *PUSetValue(NSDictionary *request)
{
    SEL hitTest = sel_registerName("objectAtPoint:displayId:bridgeDelegateToken:");
    SEL platform = sel_registerName("macPlatformElementFromTranslation:");
    if (!PUTranslator || ![PUTranslator respondsToSelector:hitTest] || ![PUTranslator respondsToSelector:platform]) {
        return @{@"ok": @NO, @"error": @"AXPTranslator cannot find an element or change it"};
    }
    NSString *app = request[@"app"], *value = request[@"value"];
    NSArray *frame = request[@"frame"];
    if (![app isKindOfClass:NSString.class] || ![value isKindOfClass:NSString.class] ||
        ![frame isKindOfClass:NSArray.class] || frame.count != 4) {
        return @{@"ok": @NO, @"error": @"set_value takes app, frame and value"};
    }
    NSDictionary *no = @{@"ok": @YES, @"took": @NO};
    NSString *token = [NSUUID UUID].UUIDString;
    id front = ((id (*)(id, SEL, unsigned, id))objc_msgSend)(
        PUTranslator, sel_registerName("frontmostApplicationWithDisplayId:bridgeDelegateToken:"), 0, token);
    NSDictionary *root = front ? PUAXAttributesOf(front, token, @[@6]) : nil;
    if (!root || ![PUText(root[@6]) isEqual:app]) return no;
    CGRect want = CGRectMake([frame[0] doubleValue], [frame[1] doubleValue], [frame[2] doubleValue],
                             [frame[3] doubleValue]);
    id hit = ((id (*)(id, SEL, CGPoint, unsigned, id))objc_msgSend)(
        PUTranslator, hitTest, CGPointMake(CGRectGetMidX(want), CGRectGetMidY(want)), 0, token);
    SEL pid = sel_registerName("pid");
    if (!hit || ((int (*)(id, SEL))objc_msgSend)(hit, pid) != ((int (*)(id, SEL))objc_msgSend)(front, pid)) return no;
    NSDictionary *a = PUAXAttributesOf(hit, token, @[@21, @25, @33, @42, @61]);
    if (![a[@21] respondsToSelector:@selector(rectValue)]) return no;
    CGRect got = [a[@21] rectValue];
    if (fabs(got.origin.x - want.origin.x) > 3 || fabs(got.origin.y - want.origin.y) > 3 ||
        fabs(got.size.width - want.size.width) > 3 || fabs(got.size.height - want.size.height) > 3) return no;
    NSString *identifier = request[@"identifier"], *label = request[@"label"];
    if (identifier && ![PUText(a[@25]) isEqual:identifier]) return no;
    if (label && ![PUText(a[@33]) isEqual:label] && ![PUText(a[@42]) isEqual:label]) return no;
    NSInteger type = [a[@61] integerValue];
    // 50 is XCUIElementTypeSecureTextField.
    if ([request[@"secure"] boolValue] && type != 50) return no;
    // A UITextView (52, a SwiftUI TextField that grows downward included) shows a value set on it and never tells its
    // app (iOS 26.5). Search (45), plain (49) and secure fields do.
    if (type != 45 && type != 49 && type != 50) return @{@"ok": @YES, @"took": @NO, @"untold": @YES};
    // An exception's reason can quote the value, so none is passed on.
    @try {
        [hit setValue:token forKey:@"bridgeDelegateToken"];
        id element = ((id (*)(id, SEL, id))objc_msgSend)(PUTranslator, platform, hit);
        if (!((BOOL (*)(id, SEL, id))objc_msgSend)(element, sel_registerName("accessibilityIsAttributeSettable:"),
                                                   @"AXValue")) return no;
        ((void (*)(id, SEL, id, id))objc_msgSend)(element, sel_registerName("accessibilitySetValue:forAttribute:"),
                                                  value, @"AXValue");
    } @catch (NSException *e) {
        return @{@"ok": @NO, @"error": @"the field's value could not be set"};
    }
    return @{@"ok": @YES, @"took": @YES};
}

static NSDictionary *PUPressButton(NSString *name)
{
    int source = [name isEqual:@"home"] ? 0x0 : [name isEqual:@"lock"] ? 0x1 : -1;
    if (source < 0) return @{@"ok": @NO, @"error": [NSString stringWithFormat:@"no button %@", name]};
    if (!PUButton) return @{@"ok": @NO, @"error": @"this Xcode's SimulatorKit has no Indigo button message"};
    for (int direction = PUDown; direction <= PUUp; direction++) {
        NSString *failure = PUDeliver(PUButton(source, direction, PUTargetDigitizer + 1));
        if (failure) return @{@"ok": @NO, @"error": failure};
        if (direction == PUDown) usleep(60000);
    }
    return @{@"ok": @YES};
}

// A modifier sent in the same report as its key is ignored, and a key 10 ms after a Shift lost the Shift; one report
// each, 25 ms after a modifier changes, typed exactly (docs/spikes/ios.md, I1).
static const useconds_t PUModifierGap = 25000, PUKeyGap = 4000, PUDetachWait = 100000;

static NSString *PUHardwareKeyboard(BOOL attached)
{
    SEL set = sel_registerName("setHardwareKeyboardEnabled:keyboardType:error:");
    if (![PUSimDevice respondsToSelector:set]) {
        return @"this CoreSimulator cannot toggle the hardware keyboard";
    }
    NSError *error = nil;
    BOOL ok = ((BOOL (*)(id, SEL, BOOL, unsigned int, NSError **))objc_msgSend)(
        PUSimDevice, set, attached, 0, &error);
    if (!ok) {
        return error ? error.localizedDescription : @"CoreSimulator refused to toggle the hardware keyboard";
    }
    return nil;
}

// Seen on an iOS 26.5 Simulator: with no hardware keyboard attached the keys arrived and Shift and Command were
// ignored (`Gary@Mail` came as `gary2mail`); with one attached the software keyboard went away, and the first Shift
// after attaching it was dropped, so a bare Shift goes first. It also keeps iOS from capitalising the first letter in
// a field just emptied: without it, on a keyboard still attached from the erase, 8 of 11 texts came changed, with it 3
// (D1384).
static BOOL PUKeyboardHeld;

static NSDictionary *PUReleaseKeys(void)
{
    if (PUKeyboardHeld) {
        PUKeyboardHeld = NO;
        usleep(PUDetachWait);
        PUHardwareKeyboard(NO);
    }
    return @{@"ok": @YES};
}

static void PUReleaseKeysAtExit(void)
{
    PUReleaseKeys();
}

static NSDictionary *PUKeys(NSArray *keys, BOOL hold)
{
    if (!PUKeyboard) {
        return @{@"ok": @NO, @"no_keyboard": @YES,
                 @"error": @"this Xcode's SimulatorKit has no Indigo keyboard message"};
    }
    if (![keys isKindOfClass:NSArray.class]) {
        PUReleaseKeys();
        return @{@"ok": @NO, @"error": @"keys is not a list"};
    }
    static const uint32_t modifiers[][2] = {{1, 0xE1}, {2, 0xE3}};
    uint32_t held = 0;
    NSString *failure = nil;
    if (!PUKeyboardHeld) {
        NSString *attachError = PUHardwareKeyboard(YES);
        if (attachError) {
            return @{@"ok": @NO, @"no_keyboard": @YES, @"error": attachError};
        }
    }
    failure = PUDeliver(PUKeyboard(0xE1, PUDown));
    usleep(PUKeyGap);
    if (!failure) failure = PUDeliver(PUKeyboard(0xE1, PUUp));
    usleep(PUModifierGap);
    for (NSArray *key in failure ? @[] : keys) {
        if (![key isKindOfClass:NSArray.class] || key.count != 2 ||
            ![key[0] isKindOfClass:NSNumber.class] || ![key[1] isKindOfClass:NSNumber.class]) {
            failure = @"a key is [usage, modifiers]";
            break;
        }
        uint32_t usage = [key[0] unsignedIntValue], want = [key[1] unsignedIntValue];
        for (size_t m = 0; m < 2 && !failure; m++) {
            uint32_t bit = modifiers[m][0];
            if ((held & bit) == (want & bit)) continue;
            failure = PUDeliver(PUKeyboard(modifiers[m][1], (want & bit) ? PUDown : PUUp));
            held ^= bit;
            usleep(PUModifierGap);
        }
        if (!failure) failure = PUDeliver(PUKeyboard(usage, PUDown));
        usleep(PUKeyGap);
        if (!failure) failure = PUDeliver(PUKeyboard(usage, PUUp));
        usleep(PUKeyGap);
        if (failure) break;
    }
    for (size_t m = 0; m < 2; m++) {
        if (held & modifiers[m][0]) PUDeliver(PUKeyboard(modifiers[m][1], PUUp));
    }
    if (hold && !failure) {
        PUKeyboardHeld = YES;
        return @{@"ok": @YES};
    }
    PUKeyboardHeld = NO;
    // Detached at once, the keyboard took the keys still on their way with it: `x1!` came as `x1`.
    usleep(PUDetachWait);
    PUHardwareKeyboard(NO);
    if (failure) return @{@"ok": @NO, @"error": failure};
    return @{@"ok": @YES};
}

// The main display's descriptor among the device's IO ports, as idb's FBFramebuffer finds it.
static id PUDisplay(id device)
{
    for (id port in PUSend(PUSend(device, "io"), "ioPorts")) {
        id descriptor = [port respondsToSelector:sel_registerName("descriptor")] ? PUSend(port, "descriptor") : nil;
        if (![descriptor respondsToSelector:sel_registerName("framebufferSurface")]) continue;
        id state = [descriptor respondsToSelector:sel_registerName("state")] ? PUSend(descriptor, "state") : nil;
        // The state is a remote proxy, which key-value coding does not reach.
        if (state && ((unsigned short (*)(id, SEL))objc_msgSend)(state, sel_registerName("displayClass")) != 0) continue;
        return descriptor;
    }
    return nil;
}

// The screen's luma, each output pixel the mean of every other pixel of a block x block square.
static void PUEmitLuma(IOSurfaceRef surface, size_t block)
{
    IOSurfaceLock(surface, kIOSurfaceLockReadOnly, NULL);
    size_t width = IOSurfaceGetWidth(surface) / block, height = IOSurfaceGetHeight(surface) / block;
    size_t row = IOSurfaceGetBytesPerRow(surface), element = IOSurfaceGetBytesPerElement(surface);
    const uint8_t *base = IOSurfaceGetBaseAddress(surface);
    NSMutableData *luma = [NSMutableData dataWithLength:width * height];
    uint8_t *out = luma.mutableBytes;
    for (size_t y = 0; y < height; y++) {
        for (size_t x = 0; x < width; x++) {
            uint32_t sum = 0, count = 0;
            for (size_t dy = 0; dy < block; dy += 2) {
                const uint8_t *p = base + (y * block + dy) * row + x * block * element;
                for (size_t dx = 0; dx < block; dx += 2, p += 2 * element) {
                    sum += (p[2] * 77 + p[1] * 150 + p[0] * 29) >> 8;
                    count++;
                }
            }
            out[y * width + x] = (uint8_t)(sum / count);
        }
    }
    IOSurfaceUnlock(surface, kIOSurfaceLockReadOnly, NULL);
    printf("{\"w\":%zu,\"h\":%zu,\"y\":\"%s\"}\n", width, height, [luma base64EncodedStringWithOptions:0].UTF8String);
    fflush(stdout);
}

// The screen as a PNG at one pixel per point, the size the runner's screenshots have.
static NSDictionary *PUScreenshot(void)
{
    id display = PUDisplay(PUSimDevice);
    id surface = display ? PUSend(display, "framebufferSurface") : nil;
    if (!surface) return @{@"ok": @NO, @"error": @"the Simulator's display has no screen buffer"};
    IOSurfaceRef ref = (__bridge IOSurfaceRef)surface;
    size_t pixelsW = IOSurfaceGetWidth(ref), pixelsH = IOSurfaceGetHeight(ref);
    size_t w = (size_t)llround(pixelsW / PUScale), h = (size_t)llround(pixelsH / PUScale);
    CGColorSpaceRef space = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    IOSurfaceLock(ref, kIOSurfaceLockReadOnly, NULL);
    CGContextRef source = CGBitmapContextCreate(IOSurfaceGetBaseAddress(ref), pixelsW, pixelsH, 8,
                                                IOSurfaceGetBytesPerRow(ref), space,
                                                kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little);
    CGImageRef full = source ? CGBitmapContextCreateImage(source) : NULL;
    IOSurfaceUnlock(ref, kIOSurfaceLockReadOnly, NULL);
    CGContextRef scaled = CGBitmapContextCreate(NULL, w, h, 8, 0, space,
                                                kCGImageAlphaNoneSkipFirst | kCGBitmapByteOrder32Little);
    CGColorSpaceRelease(space);
    if (!full || !scaled) {
        if (source) CGContextRelease(source);
        if (full) CGImageRelease(full);
        if (scaled) CGContextRelease(scaled);
        return @{@"ok": @NO, @"error": @"cannot read the screen buffer"};
    }
    CGContextSetInterpolationQuality(scaled, kCGInterpolationHigh);
    CGContextDrawImage(scaled, CGRectMake(0, 0, w, h), full);
    CGImageRef image = CGBitmapContextCreateImage(scaled);
    NSMutableData *png = [NSMutableData data];
    CGImageDestinationRef out = CGImageDestinationCreateWithData((__bridge CFMutableDataRef)png, CFSTR("public.png"), 1, NULL);
    CGImageDestinationAddImage(out, image, NULL);
    BOOL done = CGImageDestinationFinalize(out);
    CFRelease(out);
    CGImageRelease(image);
    CGImageRelease(full);
    CGContextRelease(source);
    CGContextRelease(scaled);
    if (!done) return @{@"ok": @NO, @"error": @"cannot encode the screen as a PNG"};
    return @{@"ok": @YES, @"w": @(w), @"h": @(h), @"png_b64": [png base64EncodedStringWithOptions:0]};
}

static void PUFrames(id device, double pixelsPerPoint)
{
    id display = PUDisplay(device);
    if (!display) PUFail(@"the Simulator has no main display port");
    double scale = [[PUSend(device, "deviceType") valueForKey:@"mainScreenScale"] doubleValue];
    size_t block = MAX(1, (size_t)floor(scale / pixelsPerPoint));
    id surface = PUSend(display, "framebufferSurface");
    if (!surface) PUFail(@"the Simulator's display has no screen buffer yet");
    if (IOSurfaceGetBytesPerElement((__bridge IOSurfaceRef)surface) != 4) PUFail(@"the screen buffer is not 32-bit");
    PUReply(@{@"ok": @YES});
    pid_t parent = getppid();
    uint32_t shown = 0;
    BOOL fresh = YES;
    uint64_t emitted = 0, looked = PUNowMs(), checked = PUNowMs(), lockRead = 0;
    int locked = -1;
    for (;;) {
        @autoreleasepool {
            uint64_t now = PUNowMs();
            if (now - lockRead >= 250) {
                lockRead = now;
                unsigned long long state = 0;
                ((BOOL (*)(id, SEL, unsigned long long *, NSString *, NSError **))objc_msgSend)(
                    device, sel_registerName("darwinNotificationGetState:name:error:"), &state,
                    @"com.apple.springboard.lockstate", NULL);
                if ((int)(state != 0) != locked) {
                    locked = state != 0;
                    printf("{\"locked\":%s}\n", locked ? "true" : "false");
                    fflush(stdout);
                }
            }
            if (now - looked >= 100) {
                looked = now;
                id current = PUSend(display, "framebufferSurface");
                if (current && current != surface) {
                    surface = current;
                    fresh = YES;
                }
            }
            if (now - checked >= 1000) {
                checked = now;
                if (getppid() != parent || [[device valueForKey:@"state"] integerValue] != 3) exit(0);
            }
            IOSurfaceRef ref = (__bridge IOSurfaceRef)surface;
            uint32_t seed = IOSurfaceGetSeed(ref);
            if ((fresh || seed != shown) && now - emitted >= 16) {
                shown = seed;
                fresh = NO;
                emitted = now;
                PUEmitLuma(ref, block);
            }
        }
        usleep(4000);
    }
}

// What `simctl launch` asks for, without the 110 ms the program takes to start.
static NSDictionary *PULaunch(NSString *bundle)
{
    SEL launch = sel_registerName("launchApplicationWithID:options:pid:error:");
    if (![bundle isKindOfClass:NSString.class] || ![PUSimDevice respondsToSelector:launch]) {
        return @{@"ok": @NO, @"error": @"cannot launch an app"};
    }
    int pid = 0;
    NSError *error = nil;
    BOOL done = ((BOOL (*)(id, SEL, id, id, int *, NSError **))objc_msgSend)(PUSimDevice, launch, bundle, @{}, &pid, &error);
    if (!done) return @{@"ok": @NO, @"error": [NSString stringWithFormat:@"the launch failed: %@", error.localizedDescription]};
    return @{@"ok": @YES, @"pid": @(pid)};
}

// A request that makes a handler throw (a path that is not a list of points, a value of the wrong type) answers an
// error and the helper lives; the daemon would otherwise start it again and meet the same request.
static NSDictionary *PUAnswer(char *line, size_t capacity)
{
    NSData *data = [NSData dataWithBytesNoCopy:line length:strlen(line) freeWhenDone:NO];
    NSDictionary *request = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
    NSDictionary *answer;
    @try {
        if (![request isKindOfClass:NSDictionary.class]) {
            answer = @{@"ok": @NO, @"error": @"a request is one JSON object per line"};
        } else if ([request[@"op"] isEqual:@"touch"]) {
            answer = PUTouch(request[@"path"]);
        } else if ([request[@"op"] isEqual:@"button"]) {
            answer = PUPressButton(request[@"name"]);
        } else if ([request[@"op"] isEqual:@"tree"]) {
            answer = PUTree();
        } else if ([request[@"op"] isEqual:@"launch"]) {
            answer = PULaunch(request[@"bundle"]);
        } else if ([request[@"op"] isEqual:@"front"]) {
            answer = PUFront();
        } else if ([request[@"op"] isEqual:@"set_value"]) {
            answer = PUSetValue(request);
        } else if ([request[@"op"] isEqual:@"banner"]) {
            answer = PUBanner(request);
        } else if ([request[@"op"] isEqual:@"hit"]) {
            answer = PUHit(request);
        } else if ([request[@"op"] isEqual:@"status_bar"]) {
            answer = PUStatusBar();
        } else if ([request[@"op"] isEqual:@"screenshot"]) {
            answer = PUScreenshot();
        } else if ([request[@"op"] isEqual:@"keys"]) {
            answer = PUKeys(request[@"keys"], [request[@"hold"] isEqual:@YES]);
        } else if ([request[@"op"] isEqual:@"release_keys"]) {
            answer = PUReleaseKeys();
        } else {
            answer = @{@"ok": @NO, @"error": [NSString stringWithFormat:@"unknown op %@", request[@"op"]]};
        }
    } @catch (NSException *e) {
        answer = @{@"ok": @NO, @"error": [NSString stringWithFormat:@"the helper could not answer this request (%@)", e.name]};
    }
    // Keys or a set value may carry a secret; no request line is left in this process's memory.
    memset_s(line, capacity, 0, capacity);
    NSMutableDictionary *tagged = [(answer ?: @{@"ok": @NO, @"error": @"the helper had no answer"}) mutableCopy];
    if ([request isKindOfClass:NSDictionary.class] && request[@"id"]) tagged[@"id"] = request[@"id"];
    return tagged;
}

int main(int argc, const char *argv[])
{
    @autoreleasepool {
        BOOL frames = argc == 5 && strcmp(argv[3], "frames") == 0;
        if (!frames && !(argc == 4 && strcmp(argv[3], "touch") == 0)) {
            PUFail(@"usage: simio <udid> <developer dir> touch | frames <pixels per point>");
        }
        NSString *udid = @(argv[1]), *developer = @(argv[2]);
        id device = PUDevice(udid, developer);
        if (frames) PUFrames(device, atof(argv[4]));
        void *kit = PUOpenSimulatorKit(developer);
        if (!kit) PUFail([NSString stringWithFormat:@"cannot load SimulatorKit: %s", dlerror()]);
        PUMouse = (PUMouseMessage)dlsym(kit, "IndigoHIDMessageForMouseNSEvent");
        PUButton = (PUButtonMessage)dlsym(kit, "IndigoHIDMessageForButton");
        PUKeyboard = (PUKeyboardMessage)dlsym(kit, "IndigoHIDMessageForKeyboardArbitrary");
        Class clientClass = objc_lookUpClass("SimulatorKit.SimDeviceLegacyHIDClient");
        if (!PUMouse || !clientClass) PUFail(@"this Xcode's SimulatorKit has no Indigo HID client");
        NSError *error = nil;
        PUClient = ((id (*)(id, SEL, id, NSError **))objc_msgSend)(
            PUSend(clientClass, "alloc"), sel_registerName("initWithDevice:error:"), device, &error);
        if (!PUClient) PUFail([NSString stringWithFormat:@"no HID client: %@", error]);
        id type = PUSend(device, "deviceType");
        PUPixels = [[type valueForKey:@"mainScreenSize"] sizeValue];
        PUScale = [[type valueForKey:@"mainScreenScale"] doubleValue];
        if (PUPixels.width <= 0 || PUPixels.height <= 0 || PUScale <= 0) PUFail(@"the device type has no screen size");
        NSString *translator = PUSetupTranslator();
        BOOL hasKeyboard = PUKeyboard != NULL &&
            [device respondsToSelector:sel_registerName("setHardwareKeyboardEnabled:keyboardType:error:")];
        NSMutableDictionary *ready = [@{@"ok": @YES, @"axp": translator ? @NO : @YES, @"keyboard": @(hasKeyboard),
                                        @"screen": @{@"w": @(PUPixels.width / PUScale), @"h": @(PUPixels.height / PUScale),
                                                     @"scale": @(PUScale)}} mutableCopy];
        if (translator) ready[@"why"] = translator;
        // A helper killed while a text held the hardware keyboard left it attached, which hides the software
        // keyboard; it is detached before anything else is typed, and again when this helper exits.
        if (hasKeyboard) {
            PUHardwareKeyboard(NO);
            atexit(PUReleaseKeysAtExit);
        }
        // valueForKey: throws for a key this CoreSimulator's device type does not have.
        @try {
            id family = [type valueForKey:@"productFamilyID"];
            if ([family respondsToSelector:@selector(integerValue)]) ready[@"family"] = @([family integerValue]);
            id caps = [type valueForKey:@"capabilities"];
            id inner = [caps isKindOfClass:NSDictionary.class] ? caps[@"capabilities"] : nil;
            id home = [inner isKindOfClass:NSDictionary.class] ? inner[@"HomeButtonType"] : nil;
            if ([home respondsToSelector:@selector(integerValue)]) ready[@"home_button"] = @([home integerValue]);
        } @catch (NSException *e) {
        }
        PUReply(ready);
        char *line = NULL;
        size_t capacity = 0;
        while (getline(&line, &capacity, stdin) > 0) {
            @autoreleasepool {
                PUReply(PUAnswer(line, capacity));
            }
        }
    }
    return 0;
}
