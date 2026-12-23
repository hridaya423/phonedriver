#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

BOOL PUButton(NSString *name, NSError **error);

void PUOpenApp(NSString *bundleId);

BOOL PUEndApp(NSString *bundleId);

BOOL PUOpenURL(NSURL *url, NSError **error);

NS_ASSUME_NONNULL_END
