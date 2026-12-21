#import <Foundation/Foundation.h>
#import <Security/Security.h>
#import <TargetConditionals.h>
#include <stdlib.h>
#include <string.h>

static const char service[] = "space.microapps.agentpack.token";

static NSMutableDictionary *password_query(const char *account) {
    return [@{
        (__bridge id)kSecClass: (__bridge id)kSecClassGenericPassword,
        (__bridge id)kSecAttrService: @(service),
        (__bridge id)kSecAttrAccount: @(account),
#if !TARGET_OS_OSX
        (__bridge id)kSecUseDataProtectionKeychain: @YES,
#endif
    } mutableCopy];
}

OSStatus ap_keychain_save(const char *account, const char *secret) {
    @autoreleasepool {
        NSMutableDictionary *query = password_query(account);
        if (secret == NULL) {
            OSStatus status = SecItemDelete((__bridge CFDictionaryRef)query);
            return status == errSecItemNotFound ? errSecSuccess : status;
        }
#if TARGET_OS_OSX
        // The login keychain update preserves the existing item's access control list.
        UInt32 accountLength = (UInt32)strlen(account), size = (UInt32)strlen(secret);
        #pragma clang diagnostic push
        #pragma clang diagnostic ignored "-Wdeprecated-declarations"
        SecKeychainItemRef existing = NULL;
        OSStatus status = SecKeychainFindGenericPassword(NULL, sizeof(service) - 1, service, accountLength, account, NULL, NULL, &existing);
        if (status == errSecItemNotFound) {
            status = SecKeychainAddGenericPassword(NULL, sizeof(service) - 1, service, accountLength, account, size, secret, NULL);
        } else if (status == errSecSuccess) {
            status = SecKeychainItemModifyAttributesAndData(existing, NULL, size, secret);
            CFRelease(existing);
        }
        #pragma clang diagnostic pop
        return status;
#else
        NSDictionary *attributes = @{
            (__bridge id)kSecValueData: [NSData dataWithBytes:secret length:strlen(secret)],
            (__bridge id)kSecAttrAccessible: (__bridge id)kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
        };
        NSMutableDictionary *item = [query mutableCopy];
        [item addEntriesFromDictionary:attributes];
        OSStatus status = SecItemAdd((__bridge CFDictionaryRef)item, NULL);
        if (status == errSecDuplicateItem) {
            status = SecItemUpdate((__bridge CFDictionaryRef)query, (__bridge CFDictionaryRef)attributes);
        }
        return status;
#endif
    }
}

OSStatus ap_keychain_load(const char *account, char **secret) {
    @autoreleasepool {
        NSMutableDictionary *query = password_query(account);
        query[(__bridge id)kSecReturnData] = @YES;
        CFTypeRef result = NULL;
        OSStatus status = SecItemCopyMatching((__bridge CFDictionaryRef)query, &result);
        NSData *data = CFBridgingRelease(result);
        if (status == errSecItemNotFound) return errSecSuccess;
        if (status != errSecSuccess) return status;
        if (![data isKindOfClass:NSData.class] || !data.length || memchr(data.bytes, 0, data.length)) {
            return errSecDecode;
        }
        *secret = strndup(data.bytes, data.length);
        return *secret ? errSecSuccess : errSecAllocate;
    }
}
