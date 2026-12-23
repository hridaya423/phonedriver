#import "Snapshot.h"

#import "Json.h"
#import "XCTestPrivate.h"

#define PU_TYPE(name) [XCUIElementType##name] = @"XCUIElementType" #name

static NSString *const PUTypeNames[] = {
    PU_TYPE(Any), PU_TYPE(Other), PU_TYPE(Application), PU_TYPE(Group), PU_TYPE(Window), PU_TYPE(Sheet),
    PU_TYPE(Drawer), PU_TYPE(Alert), PU_TYPE(Dialog), PU_TYPE(Button), PU_TYPE(RadioButton),
    PU_TYPE(RadioGroup), PU_TYPE(CheckBox), PU_TYPE(DisclosureTriangle), PU_TYPE(PopUpButton),
    PU_TYPE(ComboBox), PU_TYPE(MenuButton), PU_TYPE(ToolbarButton), PU_TYPE(Popover), PU_TYPE(Keyboard),
    PU_TYPE(Key), PU_TYPE(NavigationBar), PU_TYPE(TabBar), PU_TYPE(TabGroup), PU_TYPE(Toolbar),
    PU_TYPE(StatusBar), PU_TYPE(Table), PU_TYPE(TableRow), PU_TYPE(TableColumn), PU_TYPE(Outline),
    PU_TYPE(OutlineRow), PU_TYPE(Browser), PU_TYPE(CollectionView), PU_TYPE(Slider), PU_TYPE(PageIndicator),
    PU_TYPE(ProgressIndicator), PU_TYPE(ActivityIndicator), PU_TYPE(SegmentedControl), PU_TYPE(Picker),
    PU_TYPE(PickerWheel), PU_TYPE(Switch), PU_TYPE(Toggle), PU_TYPE(Link), PU_TYPE(Image), PU_TYPE(Icon),
    PU_TYPE(SearchField), PU_TYPE(ScrollView), PU_TYPE(ScrollBar), PU_TYPE(StaticText), PU_TYPE(TextField),
    PU_TYPE(SecureTextField), PU_TYPE(DatePicker), PU_TYPE(TextView), PU_TYPE(Menu), PU_TYPE(MenuItem),
    PU_TYPE(MenuBar), PU_TYPE(MenuBarItem), PU_TYPE(Map), PU_TYPE(WebView), PU_TYPE(IncrementArrow),
    PU_TYPE(DecrementArrow), PU_TYPE(Timeline), PU_TYPE(RatingIndicator), PU_TYPE(ValueIndicator),
    PU_TYPE(SplitGroup), PU_TYPE(Splitter), PU_TYPE(RelevanceIndicator), PU_TYPE(ColorWell), PU_TYPE(HelpTag),
    PU_TYPE(Matte), PU_TYPE(DockItem), PU_TYPE(Ruler), PU_TYPE(RulerMarker), PU_TYPE(Grid),
    PU_TYPE(LevelIndicator), PU_TYPE(Cell), PU_TYPE(LayoutArea), PU_TYPE(LayoutItem), PU_TYPE(Handle),
    PU_TYPE(Stepper), PU_TYPE(Tab), PU_TYPE(TouchBar), PU_TYPE(StatusItem),
};

static NSString *PUTypeName(XCUIElementType type)
{
    NSUInteger count = sizeof PUTypeNames / sizeof PUTypeNames[0];
    NSString *name = (NSUInteger)type < count ? PUTypeNames[type] : nil;
    return name ?: @"XCUIElementTypeOther";
}

static BOOL PUIsTextEntry(XCUIElementType type)
{
    return type == XCUIElementTypeTextField || type == XCUIElementTypeSecureTextField
        || type == XCUIElementTypeSearchField || type == XCUIElementTypeTextView;
}

static BOOL PUIsCheckable(XCUIElementType type)
{
    return type == XCUIElementTypeSwitch || type == XCUIElementTypeToggle || type == XCUIElementTypeCheckBox;
}

static BOOL PUIsTappable(XCUIElementType type)
{
    switch (type) {
    case XCUIElementTypeButton:
    case XCUIElementTypeCell:
    case XCUIElementTypeLink:
    case XCUIElementTypeSwitch:
    case XCUIElementTypeToggle:
    case XCUIElementTypeCheckBox:
    case XCUIElementTypeRadioButton:
    case XCUIElementTypeTab:
    case XCUIElementTypeMenuItem:
    case XCUIElementTypeKey:
    case XCUIElementTypeIcon:
        return YES;
    default:
        return PUIsTextEntry(type);
    }
}

static BOOL PUIsScrollable(XCUIElementType type)
{
    return type == XCUIElementTypeScrollView || type == XCUIElementTypeTable
        || type == XCUIElementTypeCollectionView || type == XCUIElementTypeWebView;
}

static NSString *PUString(id value)
{
    if (value == nil || value == NSNull.null) return nil;
    NSString *s = [value isKindOfClass:NSString.class] ? value : [value description];
    return s.length ? s : nil;
}

// XCTest fails a whole read asked for more than 62 levels, so an element on the last level of a read is read again
// on its own, which reaches 61 levels further. Each such read took 2 to 10 ms on the testbed's deep screen (iOS 26.5
// Simulator, 60 to 200 levels); 32 of them keep a screen whose every row is cut under about a third of a second.
// What they do not reach is reported as cut (decision D4).
static const NSInteger PUMaxReadsBelow = 32;

typedef struct {
    NSInteger maxDepth;
    NSInteger reads;
    BOOL cut;
    __unsafe_unretained NSMutableArray *elements;
} PUWalk;

static id<XCElementSnapshot> PURead(id<XCAccessibilityElement> element, NSInteger maxDepth, NSError **error);

static id<XCElementSnapshot> PUBelow(id<XCElementSnapshot> s, PUWalk *walk)
{
    id<XCElementSnapshot> below = nil;
    if (walk->reads < PUMaxReadsBelow) {
        walk->reads++;
        below = PURead(s.accessibilityElement, walk->maxDepth, nil);
    }
    if (!below) walk->cut = YES;
    return below;
}

static void PUFlatten(id<XCElementSnapshot> s, NSInteger parent, NSInteger level, CGRect screen, PUWalk *walk, NSMutableArray *out)
{
    if (level > 0 && level == walk->maxDepth - 1) {
        id<XCElementSnapshot> below = PUBelow(s, walk);
        if (below) {
            s = below;
            level = 0;
        }
    }
    NSInteger index = (NSInteger)out.count;
    XCUIElementType type = s.elementType;
    CGRect f = s.frame;
    NSMutableDictionary *n = [NSMutableDictionary dictionaryWithCapacity:8];
    n[@"p"] = @(parent);
    n[@"cls"] = PUTypeName(type);
    n[@"b"] = @[PUPoint(CGRectGetMinX(f)), PUPoint(CGRectGetMinY(f)), PUPoint(CGRectGetMaxX(f)), PUPoint(CGRectGetMaxY(f))];
    NSString *label = PUString(s.label);
    if (label) n[@"text"] = label;
    NSString *ident = PUString(s.identifier);
    if (ident) n[@"id"] = ident;
    NSString *value = PUString(s.value);
    if (value) n[@"sd"] = value;
    NSString *hint = PUString(s.placeholderValue);
    if (hint) n[@"hint"] = hint;

    NSMutableString *flags = [NSMutableString string];
    BOOL unplaced = f.origin.x == 0 && f.origin.y == 0 && f.size.width < screen.size.width * 0.9
        && f.size.height < screen.size.height * 0.5;
    if (!unplaced && !CGRectIsEmpty(CGRectIntersection(f, screen))) [flags appendString:@"vV"];
    if (s.enabled) [flags appendString:@"e"];
    if (s.selected) [flags appendString:@"s"];
    if (s.hasKeyboardFocus || s.hasFocus) [flags appendString:@"F"];
    if (PUIsCheckable(type)) {
        [flags appendString:@"c"];
        if ([value isEqualToString:@"1"]) [flags appendString:@"C"];
    }
    if (PUIsTextEntry(type)) [flags appendString:@"E"];
    if (type == XCUIElementTypeSecureTextField) [flags appendString:@"P"];
    if (PUIsScrollable(type)) [flags appendString:@"S"];
    if (flags.length) n[@"f"] = flags;
    if (PUIsTappable(type)) n[@"a"] = @[@"tap"];
    [out addObject:n];
    [walk->elements addObject:(id)s.accessibilityElement ?: NSNull.null];

    for (id<XCElementSnapshot> child in s.children) {
        PUFlatten(child, index, level + 1, screen, walk, out);
    }
}

static XCAXClient_iOS *PUClient(void)
{
    return XCUIDevice.sharedDevice.accessibilityInterface;
}

// The AX attribute names behind label, value, identifier, frame, elementType, traits (enabled,
// selected), placeholderValue and hasFocus. Mapping those key paths through XCElementSnapshot
// adds window ids, automation type and base type too, which cost about 1.5 ms per snapshot and
// changed no node on any testbed tab (spike I4, docs/spikes/ios.md).
static NSArray<NSString *> *PUAttributes(void)
{
    return @[@"XC_kAXXCAttributeLabel", @"XC_kAXXCAttributeValue", @"XC_kAXXCAttributeIdentifier",
             @"XC_kAXXCAttributeFrame", @"XC_kAXXCAttributeElementType", @"XC_kAXXCAttributeTraits",
             @"XC_kAXXCAttributePlaceholderValue", @"XC_kAXXCAttributeHasNativeFocus"];
}

static id<XCAccessibilityElement> PUActiveElement(NSError **error)
{
    id<XCAccessibilityElement> element = PUClient().activeApplications.firstObject;
    if (!element && error) *error = PUError(PURunnerErrorFailed, @"no active application");
    return element;
}

static XCUIApplication *PUApplication(int pid, NSError **error)
{
    static NSMutableDictionary<NSNumber *, XCUIApplication *> *cache;
    if (!cache) cache = [NSMutableDictionary dictionary];
    XCUIApplication *app = cache[@(pid)];
    if (!app) {
        app = [PUClient().applicationProcessTracker monitoredApplicationWithProcessIdentifier:pid];
        if (app) cache[@(pid)] = app;
    }
    if (!app && error) *error = PUError(PURunnerErrorFailed, [NSString stringWithFormat:@"no application for pid %d", pid]);
    return app;
}

// The status bar is SpringBoard's too. Its frame changes only with the orientation, which the app's width tells, so
// it is asked for once for each width.
static CGFloat PUStatusBarBottom(CGFloat width)
{
    static XCUIApplication *springboard;
    static NSMutableDictionary<NSNumber *, NSNumber *> *bottoms;
    if (!springboard) {
        springboard = [[XCUIApplication alloc] initWithBundleIdentifier:@"com.apple.springboard"];
        bottoms = [NSMutableDictionary dictionary];
    }
    NSNumber *key = @(width);
    if (!bottoms[key]) {
        XCUIElement *bar = springboard.statusBars.firstMatch;
        bottoms[key] = @(bar.exists ? CGRectGetMaxY(bar.frame) : 0);
    }
    return bottoms[key].doubleValue;
}

static XCUIApplication *PULast;

XCUIApplication *PULastApplication(void)
{
    return PULast;
}

static id<XCElementSnapshot> PUReadOnly(NSArray<NSString *> *attributes, id<XCAccessibilityElement> element, NSInteger maxDepth, NSError **error)
{
    NSMutableDictionary *params = [PUClient().defaultParameters mutableCopy];
    params[@"maxDepth"] = @(maxDepth);
    id result = [PUClient() requestSnapshotForElement:element attributes:attributes parameters:params error:error];
    if (!result) return nil;
    id<XCElementSnapshot> root = [result valueForKey:@"_rootElementSnapshot"];
    if (!root && error) *error = PUError(PURunnerErrorFailed, @"snapshot has no root element");
    return root;
}

static id<XCElementSnapshot> PURead(id<XCAccessibilityElement> element, NSInteger maxDepth, NSError **error)
{
    return PUReadOnly(PUAttributes(), element, maxDepth, error);
}

// A permission prompt belongs to SpringBoard, not to the app under it, so the app's snapshot never holds it. It is the
// fourth level of SpringBoard's tree (iOS 26.5 and 27.0), and a look at the types of the top levels took 17 ms on an
// iPhone 13 Pro Max where XCUIElement's query for alerts took 57 (decision D1377).
static const NSInteger PUAlertDepth = 5;

static id<XCElementSnapshot> PUSpringboardTop(NSArray<NSString *> *attributes, NSInteger depth)
{
    static id<XCAccessibilityElement> element;
    id<XCElementSnapshot> top = element ? PUReadOnly(attributes, element, depth, nil) : nil;
    if (top) return top;
    // The first look, or SpringBoard has started again as another process.
    XCUIApplication *springboard = [[XCUIApplication alloc] initWithBundleIdentifier:@"com.apple.springboard"];
    (void)springboard.state;
    Class<XCAccessibilityElement> elements = NSClassFromString(@"XCAccessibilityElement");
    element = [elements elementWithProcessIdentifier:[[springboard valueForKey:@"processID"] intValue]];
    return PUReadOnly(attributes, element, depth, nil);
}

static void PUCollect(id<XCElementSnapshot> s, XCUIElementType type, NSMutableArray *found)
{
    if (s.elementType == type) [found addObject:s];
    for (id<XCElementSnapshot> child in s.children) PUCollect(child, type, found);
}

static NSDictionary *PUPromptNode(NSInteger parent, id<XCElementSnapshot> s)
{
    CGRect f = s.frame;
    NSMutableDictionary *n = [NSMutableDictionary dictionaryWithCapacity:6];
    n[@"p"] = @(parent);
    n[@"cls"] = PUTypeName(s.elementType);
    n[@"b"] = @[PUPoint(CGRectGetMinX(f)), PUPoint(CGRectGetMinY(f)), PUPoint(CGRectGetMaxX(f)), PUPoint(CGRectGetMaxY(f))];
    NSString *label = PUString(s.label);
    if (label) n[@"text"] = label;
    n[@"f"] = @"vVe";
    if (s.elementType == XCUIElementTypeButton) n[@"a"] = @[@"tap"];
    return n;
}

static NSArray *PUSpringboardAlerts(NSInteger maxDepth)
{
    NSMutableArray *up = [NSMutableArray array], *out = [NSMutableArray array];
    PUCollect(PUSpringboardTop(@[@"XC_kAXXCAttributeElementType"], PUAlertDepth), XCUIElementTypeAlert, up);
    for (id<XCElementSnapshot> seen in up) {
        id<XCElementSnapshot> alert = PURead(seen.accessibilityElement, maxDepth, nil);
        if (!alert) continue;
        NSMutableArray *nodes = [NSMutableArray arrayWithObject:PUPromptNode(-1, alert)];
        for (NSNumber *type in @[@(XCUIElementTypeStaticText), @(XCUIElementTypeButton)]) {
            NSMutableArray *parts = [NSMutableArray array];
            PUCollect(alert, type.unsignedIntegerValue, parts);
            for (id<XCElementSnapshot> part in parts) [nodes addObject:PUPromptNode(0, part)];
        }
        [out addObject:nodes];
    }
    return out;
}

// A banner's card is the sixth level of SpringBoard's tree on iOS 27.0.1.
static const NSInteger PUBannerDepth = 12;

static BOOL PUBannerIn(id<XCElementSnapshot> s, CGPoint p)
{
    // Its element type is BannerNotification on iOS 26.5, so the type is left open.
    if ([s.identifier isEqualToString:@"NotificationShortLookView"]) return CGRectContainsPoint(s.frame, p);
    for (id<XCElementSnapshot> child in s.children) {
        if (PUBannerIn(child, p)) return YES;
    }
    return NO;
}

BOOL PUBannerCovers(CGPoint p)
{
    NSArray *attributes = @[@"XC_kAXXCAttributeElementType", @"XC_kAXXCAttributeIdentifier", @"XC_kAXXCAttributeFrame"];
    id<XCElementSnapshot> top = PUSpringboardTop(attributes, PUBannerDepth);
    return top && PUBannerIn(top, p);
}

// The element of each node of the last snapshot, in its order.
static NSMutableArray *PUKept(void)
{
    static NSMutableArray *kept;
    static dispatch_once_t once;
    dispatch_once(&once, ^{ kept = [NSMutableArray array]; });
    return kept;
}

// XCTest's visibility attribute is false for an element the app draws nothing of, such as a row of a list it has put
// a view over. It costs about 7 ms an element, so it is read only for the nodes asked about.
static NSNumber *PUElementShown(id<XCAccessibilityElement> element, NSError **error)
{
    NSMutableDictionary *params = [PUClient().defaultParameters mutableCopy];
    params[@"maxDepth"] = @1;
    id result = [PUClient() requestSnapshotForElement:element attributes:@[@"XC_kAXXCAttributeIsVisible"] parameters:params error:error];
    NSDictionary *more = [[result valueForKey:@"_rootElementSnapshot"] valueForKey:@"additionalAttributes"];
    // Beside the answer comes the element's class name, a string.
    for (id value in more.allValues) {
        if ([value isKindOfClass:NSNumber.class]) return value;
    }
    if (error && !*error) *error = PUError(PURunnerErrorFailed, @"XCTest did not say whether the element is visible");
    return nil;
}

NSDictionary *PUShown(NSArray *nodes, NSError **error)
{
    if (![nodes isKindOfClass:NSArray.class]) {
        if (error) *error = PUError(PURunnerErrorBadRequest, @"nodes must be a list of node numbers");
        return nil;
    }
    NSMutableArray *shown = [NSMutableArray arrayWithCapacity:nodes.count];
    for (id number in nodes) {
        id element = nil;
        @synchronized(PUKept()) {
            if ([number isKindOfClass:NSNumber.class] && [number unsignedIntegerValue] < PUKept().count) {
                element = PUKept()[[number unsignedIntegerValue]];
            }
        }
        if (!element || element == NSNull.null) {
            if (error) *error = PUError(PURunnerErrorBadRequest, @"no such node in the last snapshot");
            return nil;
        }
        NSNumber *answer = PUElementShown(element, error);
        if (!answer) return nil;
        [shown addObject:@(answer.boolValue)];
    }
    return @{@"shown": shown};
}

NSDictionary *PUFront(NSError **error)
{
    id<XCAccessibilityElement> element = PUActiveElement(error);
    if (!element) return nil;
    int pid = element.processIdentifier;
    XCUIApplication *app = PUApplication(pid, error);
    if (!app) return nil;
    PULast = app;
    return @{@"app": @{@"bundle_id": app.bundleID ?: @"", @"pid": @(pid)}};
}

NSDictionary *PUSnapshot(NSInteger maxDepth, NSError **error)
{
    id<XCAccessibilityElement> element = PUActiveElement(error);
    if (!element) return nil;
    int pid = element.processIdentifier;
    XCUIApplication *app = PUApplication(pid, error);
    if (!app) return nil;
    PULast = app;

    id<XCElementSnapshot> root = PURead(element, maxDepth, error);
    if (!root) return nil;

    NSMutableArray *nodes = [NSMutableArray arrayWithCapacity:256];
    NSMutableArray *elements = [NSMutableArray arrayWithCapacity:256];
    PUWalk walk = {.maxDepth = maxDepth, .elements = elements};
    PUFlatten(root, -1, 0, root.frame, &walk, nodes);
    @synchronized(PUKept()) {
        [PUKept() setArray:elements];
    }
    NSMutableDictionary *reply = [@{@"app": @{@"bundle_id": app.bundleID ?: @"", @"pid": @(pid)}, @"nodes": nodes} mutableCopy];
    if (walk.cut) reply[@"cut"] = @YES;
    NSArray *alerts = PUSpringboardAlerts(maxDepth);
    if (alerts.count) reply[@"alerts"] = alerts;
    CGFloat bar = PUStatusBarBottom(root.frame.size.width);
    if (bar > 0) reply[@"bar"] = @(bar);
    return reply;
}
