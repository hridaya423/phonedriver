// Declarations of private XCTest API, trimmed to what PhonedriverRunner calls.
// Derived from WebDriverAgent's PrivateHeaders/XCTest (BSD-3, see NOTICE):
// XCSynthesizedEventRecord.h, XCPointerEventPath.h, XCUIDevice.h, XCAXClient_iOS.h,
// XCUIApplicationProcessTracker-Protocol.h, XCUIApplication.h, XCTRunnerDaemonSession.h,
// XCTMessagingChannel_RunnerToDaemon-Protocol.h and WebDriverAgentLib/Routing/FBXCElementSnapshot.h.
// Private API drifts between Xcode releases; this matches Xcode 27.0 (27A266a).

#import <XCTest/XCTest.h>
#import <UIKit/UIKit.h>

NS_ASSUME_NONNULL_BEGIN

@interface XCPointerEventPath : NSObject
- (id)initForTouchAtPoint:(CGPoint)point offset:(double)offset;
- (id)initForTextInput;
- (void)typeText:(NSString *)text atOffset:(double)offset typingSpeed:(unsigned long long)speed shouldRedact:(BOOL)redact;
- (void)typeKey:(NSString *)key modifiers:(unsigned long long)modifiers atOffset:(double)offset;
- (void)moveToPoint:(CGPoint)point atOffset:(double)offset;
- (void)liftUpAtOffset:(double)offset;
- (void)setModifiers:(unsigned long long)modifiers mergeWithCurrentModifierFlags:(BOOL)merge atOffset:(double)offset;
@end

@interface XCSynthesizedEventRecord : NSObject
- (id)initWithName:(NSString *)name interfaceOrientation:(long long)orientation;
- (void)addPointerEventPath:(XCPointerEventPath *)path;
@end

@protocol XCUIEventSynthesizing <NSObject>
- (void)synthesizeEvent:(XCSynthesizedEventRecord *)event
             completion:(void (^)(BOOL success, NSError *_Nullable error))completion;
@end

@protocol XCTMessagingChannel_RunnerToDaemon <NSObject>
- (void)_XCT_openDefaultApplicationForURL:(NSURL *)url
                               completion:(void (^)(BOOL success, NSError *_Nullable error))completion;
- (void)_XCT_updateDeviceOrientation:(long long)orientation completion:(void (^)(NSError *_Nullable error))completion;
@end

@interface XCTRunnerDaemonSession : NSObject
+ (instancetype)sharedSession;
@property (readonly) id<XCTMessagingChannel_RunnerToDaemon> daemonProxy;
// The completion takes arguments this declaration leaves out.
- (void)terminateApplicationWithBundleID:(NSString *)bundleID pid:(int)pid completion:(void (^)(void))completion;
@end

@interface LSApplicationWorkspace : NSObject
+ (instancetype)defaultWorkspace;
- (BOOL)openApplicationWithBundleID:(NSString *)bundleID;
@end

@protocol XCUIApplicationProcessTracker <NSObject>
- (nullable XCUIApplication *)monitoredApplicationWithProcessIdentifier:(int)pid;
@end

@protocol XCAccessibilityElement <NSObject>
+ (id<XCAccessibilityElement>)elementWithProcessIdentifier:(int)pid;
@property (readonly) int processIdentifier;
@end

@interface XCAXClient_iOS : NSObject
@property (readonly) id<XCUIApplicationProcessTracker> applicationProcessTracker;
- (NSArray<id<XCAccessibilityElement>> *)activeApplications;
- (NSDictionary *)defaultParameters;
- (nullable id)requestSnapshotForElement:(id<XCAccessibilityElement>)element
                              attributes:(NSArray *)attributes
                              parameters:(NSDictionary *)parameters
                                   error:(NSError **)error;
@end

@interface XCUIDevice (PhonedriverPrivate)
- (XCAXClient_iOS *)accessibilityInterface;
- (id<XCUIEventSynthesizing>)eventSynthesizer;
- (void)pressLockButton;
@end

@interface XCUIApplication (PhonedriverPrivate)
@property (readonly) NSString *bundleID;
@property (readonly) long long interfaceOrientation;
@property (readonly) int processID;
@end

@protocol XCElementSnapshot <XCUIElementAttributes>
@property (copy) NSArray<id<XCElementSnapshot>> *children;
@property (readonly) id<XCAccessibilityElement> accessibilityElement;
@property BOOL hasKeyboardFocus;
@end

NS_ASSUME_NONNULL_END
