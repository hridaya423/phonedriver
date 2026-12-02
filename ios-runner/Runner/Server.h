#import <Foundation/Foundation.h>

NS_ASSUME_NONNULL_BEGIN

typedef void (^PUHandler)(NSDictionary *request, void (^reply)(NSDictionary *));

@interface PUServer : NSObject
/// Serves `handler` on `port` to one connection at a time; a connection's first frame must prove `token`. A later
/// frame is read without waiting for the reply to the one before, and the handler runs on the main run loop, also
/// inside the run loop of an earlier request that waits there. A reply carries its request's id.
- (instancetype)initWithPort:(uint16_t)port token:(NSString *)token handler:(PUHandler)handler;
- (BOOL)start:(NSError **)error;
@end

NS_ASSUME_NONNULL_END
