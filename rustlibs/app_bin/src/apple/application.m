#import <AppKit/AppKit.h>
#include <objc/message.h>
#include <objc/runtime.h>
#include <stdbool.h>
#include <stdint.h>

static bool launched;

static void set_main_menu(id self, SEL name, NSMenu *menu) {
    if (!launched) return;
    struct objc_super parent = {self, NSApplication.class};
    ((void (*)(struct objc_super *, SEL, NSMenu *))objc_msgSendSuper)(&parent, name, menu);
}

static void finish_launching(id self, SEL name) {
    struct objc_super parent = {self, NSApplication.class};
    ((void (*)(struct objc_super *, SEL))objc_msgSendSuper)(&parent, name);
    launched = true;
}

// SDL launches with a stand-in menu, for which AppKit loads the Writing Tools framework before the
// window opens. The app sets its own menu after the first frame, so the stand-in is left out.
void ap_launch_without_menu(void) {
    Class app = NSClassFromString(@"SDL3Application");
    if (!app || NSApp) return;
    class_addMethod(app, @selector(setMainMenu:), (IMP)set_main_menu, "v@:@");
    class_addMethod(app, @selector(finishLaunching), (IMP)finish_launching, "v@:");
}

// The standard commands of a Mac app, by their menu IDs (menu.rs).
void ap_standard_command(int64_t command) {
    NSWindow *window = NSApp.keyWindow ?: NSApp.mainWindow;
    switch (command) {
        case 20: [NSApp hide:nil]; break;
        case 21: [NSApp hideOtherApplications:nil]; break;
        case 22: [NSApp unhideAllApplications:nil]; break;
        case 23: [window performMiniaturize:nil]; break;
        case 24: [window performZoom:nil]; break;
        case 25: [window toggleFullScreen:nil]; break;
    }
}
