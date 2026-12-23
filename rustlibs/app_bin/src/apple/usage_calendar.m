#import <Foundation/Foundation.h>
#include <stdbool.h>
#include <stdint.h>

// Whether the system writes times without AM and PM.
bool ap_usage_whole_day_clock(void) {
    @autoreleasepool {
        return ![[NSDateFormatter dateFormatFromTemplate:@"j" options:0 locale:NSLocale.currentLocale] containsString:@"a"];
    }
}

// Returns the first n boundaries plus the exclusive end at starts[n].
size_t ap_usage_boundaries(int range, int64_t now, const char *zone, int64_t starts[33], uint8_t marks[32]) {
    @autoreleasepool {
        NSCalendar *calendar = [[NSCalendar alloc] initWithCalendarIdentifier:NSCalendarIdentifierGregorian];
        calendar.timeZone = zone ? [NSTimeZone timeZoneWithName:[NSString stringWithUTF8String:zone]] : [NSTimeZone localTimeZone];
        calendar.firstWeekday = 2;
        calendar.minimumDaysInFirstWeek = 4;
        NSCalendarUnit span = range == 0 ? NSCalendarUnitDay : range == 1 ? NSCalendarUnitWeekOfYear : NSCalendarUnitMonth;
        NSCalendarUnit step = range == 0 ? NSCalendarUnitHour : NSCalendarUnitDay;
        NSDate *date = [NSDate dateWithTimeIntervalSince1970:(NSTimeInterval)now];
        NSDate *cursor;
        NSTimeInterval duration;
        if (![calendar rangeOfUnit:span startDate:&cursor interval:&duration forDate:date]) return 0;
        NSDate *end = [cursor dateByAddingTimeInterval:duration];
        size_t count = 0;
        while ([cursor compare:end] == NSOrderedAscending && count < 32) {
            starts[count] = (int64_t)cursor.timeIntervalSince1970;
            marks[count] = (uint8_t)[calendar component:step fromDate:cursor];
            count++;
            cursor = [calendar dateByAddingUnit:step value:1 toDate:cursor options:0];
            if (!cursor) return 0;
        }
        starts[count] = (int64_t)end.timeIntervalSince1970;
        return count;
    }
}
