#import <XCTest/XCTest.h>

NS_ASSUME_NONNULL_BEGIN

// The app in front, `{"app": {"bundle_id", "pid"}}`, without reading its screen.
NSDictionary *_Nullable PUFront(NSError **error);

// Whether a notification banner lies over this point of the screen.
BOOL PUBannerCovers(CGPoint p);

NSDictionary *_Nullable PUSnapshot(NSInteger maxDepth, NSError **error);

// Whether XCTest calls each of these nodes of the last snapshot visible: `{"shown": [bool]}`.
NSDictionary *_Nullable PUShown(NSArray *nodes, NSError **error);

// The app of the last snapshot: the one whose screen the daemon's points are in.
XCUIApplication *_Nullable PULastApplication(void);

NS_ASSUME_NONNULL_END
