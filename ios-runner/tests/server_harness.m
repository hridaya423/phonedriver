#import <Foundation/Foundation.h>

#import "Server.h"

int main(int argc, char **argv)
{
    @autoreleasepool {
        if (argc < 2) {
            fprintf(stderr, "usage: server_harness <port> [token]\n");
            return 2;
        }
        NSString *token = argc > 2 ? @(argv[2]) : @"";
        PUServer *server = [[PUServer alloc] initWithPort:(uint16_t)atoi(argv[1]) token:token handler:^(NSDictionary *request, void (^reply)(NSDictionary *)) {
            if ([request[@"op"] isEqual:@"cut"]) {
                // A field of 511 characters and an emoji, as iOS cuts its value: 512 units, the last half a pair.
                unichar half = 0xD83D;
                NSString *value = [[@"" stringByPaddingToLength:511 withString:@"a" startingAtIndex:0] stringByAppendingString:[NSString stringWithCharacters:&half length:1]];
                reply(@{@"id": request[@"id"] ?: @0, @"ok": @YES, @"nodes": @[@{@"sd": value, @"text": @"whole 😀"}]});
                return;
            }
            reply(@{@"id": request[@"id"] ?: @0, @"ok": @YES, @"op": request[@"op"] ?: @"", @"version": @"0.2.0"});
        }];
        NSError *error = nil;
        if (![server start:&error]) {
            fprintf(stderr, "%s\n", error.localizedDescription.UTF8String);
            return 1;
        }
        printf("ready\n");
        fflush(stdout);
        CFRunLoopRun();
    }
    return 0;
}
