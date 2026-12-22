#import <AppKit/AppKit.h>
#import <Metal/Metal.h>
#import <QuartzCore/CAMetalLayer.h>
#import <libproc.h>
#include <unistd.h>

int main(int argc, const char **argv) {
    @autoreleasepool {
        NSApplication *app = NSApplication.sharedApplication;
        [app setActivationPolicy:NSApplicationActivationPolicyRegular];
        NSWindow *window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0, 0, 1200, 800)
            styleMask:NSWindowStyleMaskTitled | NSWindowStyleMaskClosable | NSWindowStyleMaskResizable
            backing:NSBackingStoreBuffered defer:NO];
        window.title = @"Native memory control";
        CAMetalLayer *layer = nil;
        id<MTLCommandQueue> queue = nil;
        if (argc > 1 && strncmp(argv[1], "metal", 5) == 0) {
            layer = [CAMetalLayer layer];
            layer.device = MTLCreateSystemDefaultDevice();
            layer.pixelFormat = MTLPixelFormatBGRA8Unorm;
            layer.framebufferOnly = YES;
            layer.maximumDrawableCount = 2;
            window.contentView.wantsLayer = YES;
            window.contentView.layer = layer;
            const int scale = strcmp(argv[1], "metal2x") == 0 ? 2 : 1;
            layer.contentsScale = scale;
            layer.drawableSize = CGSizeMake(1200 * scale, 800 * scale);
            queue = [layer.device newCommandQueue];
            if (!queue) return 3;
        }
        [window center];
        [window makeKeyAndOrderFront:nil];
        [app finishLaunching];
        for (int i = 0; i < 2 && layer; ++i) {
            @autoreleasepool {
                id<CAMetalDrawable> drawable = [layer nextDrawable];
                if (!drawable) return 4;
                MTLRenderPassDescriptor *pass = [MTLRenderPassDescriptor renderPassDescriptor];
                pass.colorAttachments[0].texture = drawable.texture;
                pass.colorAttachments[0].loadAction = MTLLoadActionClear;
                pass.colorAttachments[0].storeAction = MTLStoreActionStore;
                pass.colorAttachments[0].clearColor = MTLClearColorMake(0.1, 0.1, 0.1, 1);
                id<MTLCommandBuffer> commands = [queue commandBuffer];
                [[commands renderCommandEncoderWithDescriptor:pass] endEncoding];
                [commands presentDrawable:drawable];
                [commands commit];
                [commands waitUntilCompleted];
                if (commands.status != MTLCommandBufferStatusCompleted) return 5;
            }
        }
        [NSRunLoop.currentRunLoop runUntilDate:[NSDate dateWithTimeIntervalSinceNow:0.5]];
        struct rusage_info_v4 usage;
        if (proc_pid_rusage(getpid(), RUSAGE_INFO_V4, (rusage_info_t *)&usage)) return 2;
        printf("CONTROL rss_mib=%.2f footprint_mib=%.2f drawable=%.0fx%.0f\n",
            usage.ri_resident_size / 1048576.0, usage.ri_phys_footprint / 1048576.0,
            layer.drawableSize.width, layer.drawableSize.height);
        fflush(stdout);
        getchar();
        [window orderOut:nil];
    }
}
