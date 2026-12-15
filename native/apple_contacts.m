#import <Contacts/Contacts.h>
#import <Foundation/Foundation.h>
#include <stdlib.h>
#include <string.h>

// Safe for diagnostics. Do not instantiate a store or request access here.
int eidx_apple_contacts_auth_status(void) {
    @autoreleasepool {
        return (int)[CNContactStore authorizationStatusForEntityType:CNEntityTypeContacts];
    }
}

static int fail(char **error, int code, const char *message) {
    if (error) *error = strdup(message);
    return code;
}

// 0 = complete snapshot, 1 = permission refused, 2 = read/encoding error.
// Only fixed diagnostics cross the boundary. NSError can include personal data.
int eidx_apple_contacts_fetch_json(char **out_json, char **out_error) {
    if (out_error) *out_error = NULL;
    if (!out_json) return fail(out_error, 2, "Missing Contacts output buffer");
    *out_json = NULL;
    @autoreleasepool {
        int status = eidx_apple_contacts_auth_status();
        // Limited is 4 even when the SDK lacks a usable macOS enum constant.
        if (status != CNAuthorizationStatusAuthorized && status != 4) {
            return fail(out_error, 1, "Check System Settings -> Privacy & Security -> Contacts");
        }
        @try {
            NSArray<id<CNKeyDescriptor>> *keys = @[
                CNContactIdentifierKey, CNContactGivenNameKey, CNContactFamilyNameKey,
                CNContactMiddleNameKey, CNContactNamePrefixKey, CNContactNameSuffixKey,
                CNContactNicknameKey, CNContactOrganizationNameKey,
                CNContactEmailAddressesKey, CNContactPhoneNumbersKey
            ];
            CNContactFetchRequest *request = [[CNContactFetchRequest alloc] initWithKeysToFetch:keys];
            CNContactStore *store = [[CNContactStore alloc] init];
            NSMutableArray *rows = [NSMutableArray array];
            NSError *error = nil;
            BOOL ok = [store enumerateContactsWithFetchRequest:request error:&error
                usingBlock:^(CNContact *contact, BOOL *stop) {
                    (void)stop;
                    NSMutableArray *emails = [NSMutableArray array];
                    for (CNLabeledValue<NSString *> *email in contact.emailAddresses) {
                        [emails addObject:email.value];
                    }
                    NSMutableArray *phones = [NSMutableArray array];
                    for (CNLabeledValue<CNPhoneNumber *> *phone in contact.phoneNumbers) {
                        [phones addObject:phone.value.stringValue];
                    }
                    [rows addObject:@{
                        @"identifier": contact.identifier,
                        @"prefix": contact.namePrefix, @"given": contact.givenName,
                        @"middle": contact.middleName, @"family": contact.familyName,
                        @"suffix": contact.nameSuffix, @"nickname": contact.nickname,
                        @"organization": contact.organizationName,
                        @"emails": emails, @"phones": phones
                    }];
                }];
            if (!ok) {
                if ([error.domain isEqualToString:CNErrorDomain] && error.code == CNErrorCodeAuthorizationDenied) {
                    return fail(out_error, 1, "Check System Settings -> Privacy & Security -> Contacts");
                }
                return fail(out_error, 2, "Cannot enumerate Apple Contacts");
            }
            NSData *data = [NSJSONSerialization dataWithJSONObject:rows options:0 error:NULL];
            if (!data || !(*out_json = strndup(data.bytes, data.length))) {
                return fail(out_error, 2, "Cannot encode Apple Contacts");
            }
            return 0;
        } @catch (NSException *exception) {
            return fail(out_error, 2, "Cannot read Apple Contacts");
        }
    }
}

void eidx_apple_contacts_free(char *ptr) {
    free(ptr);
}
