#import <AppKit/AppKit.h>
#import <Foundation/Foundation.h>
#import <ServiceManagement/ServiceManagement.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

static NSString *const kGatewayAgentPlistName = @"space.microapps.agentpack.desktop.gateway.plist";
static NSString *const kReleaseVersionInfoKey = @"AgentpackReleaseVersion";
static NSString *const kRegisteredVersionDefaultsKey = @"GatewayLoginServiceReleaseVersion";

static SMAppService *gateway_service(void) {
    return [SMAppService agentServiceWithPlistName:kGatewayAgentPlistName];
}

static void write_error(NSError *error, char *buf, size_t cap) {
    if (buf == NULL || cap == 0) {
        return;
    }
    const char *msg = "ServiceManagement operation failed";
    if (error != nil && error.localizedDescription != nil) {
        const char *utf8 = error.localizedDescription.UTF8String;
        if (utf8 != NULL && utf8[0] != 0) {
            msg = utf8;
        }
    }
    size_t len = strlen(msg);
    if (len >= cap) {
        len = cap - 1;
    }
    memcpy(buf, msg, len);
    buf[len] = 0;
}

int32_t ap_service_status(void) {
    @autoreleasepool {
        return (int32_t)gateway_service().status;
    }
}

int32_t ap_service_register(char *err_buf, size_t err_cap) {
    @autoreleasepool {
        SMAppService *service = gateway_service();
        NSError *error = nil;
        BOOL ok = [service registerAndReturnError:&error];
        if (!ok && service.status != SMAppServiceStatusRequiresApproval) {
            write_error(error, err_buf, err_cap);
            return -1;
        }
        id releaseVersion = [NSBundle.mainBundle objectForInfoDictionaryKey:kReleaseVersionInfoKey];
        if ([releaseVersion isKindOfClass:NSString.class] && [(NSString *)releaseVersion length] > 0) {
            [NSUserDefaults.standardUserDefaults setObject:releaseVersion forKey:kRegisteredVersionDefaultsKey];
        }
        return (int32_t)service.status;
    }
}

int32_t ap_service_unregister(char *err_buf, size_t err_cap) {
    @autoreleasepool {
        SMAppService *service = gateway_service();
        dispatch_semaphore_t done = dispatch_semaphore_create(0);
        __block NSError *unregisterError = nil;
        [service unregisterWithCompletionHandler:^(NSError * _Nullable error) {
            unregisterError = error;
            dispatch_semaphore_signal(done);
        }];
        dispatch_time_t timeout = dispatch_time(DISPATCH_TIME_NOW, (int64_t)(15 * NSEC_PER_SEC));
        if (dispatch_semaphore_wait(done, timeout) != 0) {
            NSError *timeoutErr = [NSError errorWithDomain:@"space.microapps.agentpack"
                                                      code:1
                                                  userInfo:@{ NSLocalizedDescriptionKey: @"Timed out waiting for login service removal" }];
            write_error(timeoutErr, err_buf, err_cap);
            return -1;
        }
        if (unregisterError != nil) {
            write_error(unregisterError, err_buf, err_cap);
            return -1;
        }
        [NSUserDefaults.standardUserDefaults removeObjectForKey:kRegisteredVersionDefaultsKey];
        return (int32_t)service.status;
    }
}

void ap_service_open_login_items(void) {
    @autoreleasepool {
        [SMAppService openSystemSettingsLoginItems];
    }
}

bool ap_service_can_register(void) {
    @autoreleasepool {
        NSNumber *readOnly = nil;
        if ([NSBundle.mainBundle.bundleURL getResourceValue:&readOnly
                                                     forKey:NSURLVolumeIsReadOnlyKey
                                                      error:nil]) {
            return ![readOnly boolValue];
        }
        return true;
    }
}

bool ap_service_version_changed(void) {
    @autoreleasepool {
        id releaseVersion = [NSBundle.mainBundle objectForInfoDictionaryKey:kReleaseVersionInfoKey];
        if (![releaseVersion isKindOfClass:NSString.class] || [(NSString *)releaseVersion length] == 0) {
            return false;
        }
        NSString *recorded = [NSUserDefaults.standardUserDefaults stringForKey:kRegisteredVersionDefaultsKey];
        return recorded == nil || ![recorded isEqualToString:(NSString *)releaseVersion];
    }
}

void ap_set_badge(size_t count) {
    @autoreleasepool {
        NSApp.dockTile.badgeLabel = count > 0 ? [NSString stringWithFormat:@"%zu", count] : nil;
    }
}

void ap_show_about_panel(void) {
    @autoreleasepool {
        if (NSApp != nil) {
            [NSApp orderFrontStandardAboutPanel:nil];
        }
    }
}
