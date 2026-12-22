// Says "image" (with it written as PNG to the path it's given) or "none" for
// the Mac's clipboard, once at start and again whenever it changes.
ObjC.import('AppKit');
function run(argv) {
  const pb = $.NSPasteboard.generalPasteboard;
  let seen = -1;
  for (;;) {
    const n = pb.changeCount;
    if (n !== seen) {
      seen = n;
      let png = pb.dataForType($.NSPasteboardTypePNG);
      if (png.isNil()) {
        // Browsers and Preview often copy TIFF only.
        const tiff = pb.dataForType($.NSPasteboardTypeTIFF);
        if (!tiff.isNil()) png = $.NSBitmapImageRep.imageRepWithData(tiff).representationUsingTypeProperties($.NSBitmapImageFileTypePNG, $({}));
      }
      if (!png.isNil() && png.writeToFileAtomically(argv[0], true)) console.log('image');
      else console.log('none');
    }
    delay(0.3);
  }
}
