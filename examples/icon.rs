//! Draws an SVG at every size an app icon needs: `icon IN.svg OUT.iconset`
use objc2::AnyThread;
use objc2_app_kit::*;
use objc2_foundation::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    std::fs::create_dir_all(&args[2]).unwrap();
    let image = NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(&args[1])).expect("an SVG");
    for size in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let side = size * scale;
            let picture = unsafe {
                NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                    NSBitmapImageRep::alloc(), std::ptr::null_mut(), side, side, 8, 4, true, false, NSCalibratedRGBColorSpace, 0, 0,
                )
            }
            .unwrap();
            NSGraphicsContext::saveGraphicsState_class();
            NSGraphicsContext::setCurrentContext(NSGraphicsContext::graphicsContextWithBitmapImageRep(&picture).as_deref());
            image.drawInRect(NSRect::new(NSPoint::ZERO, NSSize::new(side as f64, side as f64)));
            NSGraphicsContext::restoreGraphicsState_class();
            let png = unsafe { picture.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }.unwrap();
            let name = if scale == 1 { format!("icon_{size}x{size}.png") } else { format!("icon_{size}x{size}@2x.png") };
            std::fs::write(format!("{}/{name}", args[2]), png.to_vec()).unwrap();
        }
    }
}
