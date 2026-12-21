#import <Foundation/Foundation.h>
#import <Sparkle/Sparkle.h>
#include <stdbool.h>

static SPUStandardUpdaterController *apUpdaterController;

static BOOL has_non_empty_info_string(NSString *key) {
    id value = [NSBundle.mainBundle objectForInfoDictionaryKey:key];
    return [value isKindOfClass:NSString.class] && [(NSString *)value length] > 0;
}

bool ap_sparkle_start(void) {
    @autoreleasepool {
        if (!NSThread.isMainThread) {
            return false;
        }
        if (apUpdaterController != nil) {
            return true;
        }
        if (!has_non_empty_info_string(@"SUFeedURL") || !has_non_empty_info_string(@"SUPublicEDKey")) {
            return false;
        }
        apUpdaterController = [[SPUStandardUpdaterController alloc]
            initWithStartingUpdater:YES
                    updaterDelegate:nil
                 userDriverDelegate:nil];
        return apUpdaterController != nil;
    }
}

bool ap_sparkle_available(void) {
    return apUpdaterController != nil;
}

bool ap_sparkle_check(void) {
    @autoreleasepool {
        if (!NSThread.isMainThread || apUpdaterController == nil) {
            return false;
        }
        [apUpdaterController checkForUpdates:nil];
        return true;
    }
}
