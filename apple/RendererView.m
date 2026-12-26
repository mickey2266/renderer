#import "RendererView.h"
#import "AngleSurface.h"
#import "DisplayTurns.h"
#import "FieldInput.h"
#import "FocusGrid.h"
#import "TimedLayer.h"
#import "renderer.h"
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <os/log.h>

static const NSTimeInterval kRepeatDelay = 0.4;
static const NSTimeInterval kRepeatInterval = 0.1;

#if TARGET_OS_TV
static NSString *const kStorageKey = @"renderer.storage";
// Well inside the 500 KB of its defaults that tvOS keeps for an app.
static const NSUInteger kStorageMost = 400 << 10;
#endif

#if TARGET_OS_TV
@interface RendererView () <UITextFieldDelegate>
#else
@interface RendererView () <UIDocumentPickerDelegate, UIScrollViewDelegate>
#endif
@end

@implementation RendererView {
  Renderer *_renderer;
  AngleSurface *_surface;
  /// The view's own layer, which only the main thread may ask it for.
  TimedLayer *_timed;
  DisplayTurns *_turns;
  BOOL _isAttached;
  NSMutableDictionary<NSNumber *, NSTimer *> *_held;
  NSMapTable<UITouch *, NSNumber *> *_ids;
  uint32_t _lastId;
  RendererShape _shape;
  NSDictionary *_field;
#if TARGET_OS_TV
  FocusGrid *_grid;
  /// The system's own, for its full-screen keyboard.
  UITextField *_typing;
  BOOL _isDone;
#else
  FieldInput *_input;
  UIScrollView *_statusBarTaps;
  /// What the keyboard covers of the bottom, in points.
  CGFloat _keyboard;
#endif
}

+ (Class)layerClass {
  return TimedLayer.class;
}

static AngleSurface *surfaceOf(void *view) {
  return ((__bridge RendererView *)view)->_surface;
}

static const char *attachSurface(void *view) {
  return [surfaceOf(view) attach];
}

static void detachSurface(void *view) {
  [surfaceOf(view) detach];
}

static void swapSurface(void *view) {
  [((__bridge RendererView *)view)->_timed handOver];
  [surfaceOf(view) swap];
  [((__bridge RendererView *)view)->_turns wait];
}

static int shownFrames(void *view, RendererShown *frames, int most) {
  return [((__bridge RendererView *)view)->_timed takeShown:frames most:most];
}

static const void *functionNamed(void *view, const char *name) {
  return [surfaceOf(view) functionNamed:name];
}

#if TARGET_OS_TV
static void keepStorage(NSString *json) {
  NSData *data = [json dataUsingEncoding:NSUTF8StringEncoding];
  if (data.length > kStorageMost) {
    NSMutableArray<NSArray<NSString *> *> *items =
        [NSJSONSerialization JSONObjectWithData:data options:NSJSONReadingMutableContainers error:nil];
    if (![items isKindOfClass:NSMutableArray.class]) return;
    [items sortUsingComparator:^NSComparisonResult(NSArray<NSString *> *a, NSArray<NSString *> *b) {
      return [@(b.lastObject.length) compare:@(a.lastObject.length)];
    }];
    do {
      [items removeObjectAtIndex:0];
      data = [NSJSONSerialization dataWithJSONObject:items options:0 error:nil];
    } while (items.count && data.length > kStorageMost);
  }
  NSString *kept = data ? [[NSString alloc] initWithData:data encoding:NSUTF8StringEncoding] : nil;
  if (kept) [NSUserDefaults.standardUserDefaults setObject:kept forKey:kStorageKey];
}
#endif

static void tell(void *data, int kind, const char *text, int flag) {
  __weak RendererView *weakView = (__bridge RendererView *)data;
  NSString *string = @(text) ?: @"";
  dispatch_async(dispatch_get_main_queue(), ^{
    RendererView *view = weakView;
    id<RendererViewListener> listener = view.listener;
    switch (kind) {
      case RENDERER_MESSAGE: return [listener rendererDidReceiveMessage:string];
      case RENDERER_LINK: return [listener rendererDidOpenLink:string];
      case RENDERER_FAILED: return [listener rendererDidFail:string];
      case RENDERER_FIELD: return [view showField:[NSJSONSerialization JSONObjectWithData:[string dataUsingEncoding:NSUTF8StringEncoding] options:0 error:nil]];
      case RENDERER_NO_FIELD: return [view showField:nil];
      case RENDERER_KEYBOARD: return [view showKeyboard:flag != 0];
      case RENDERER_EDIT_MENU: return [view showMenu:string];
      case RENDERER_COPY: return [view copyText:string];
      case RENDERER_PASTE: return [view paste];
      case RENDERER_PICK_FILES: return [view pickFiles:string multiple:flag != 0];
#if TARGET_OS_TV
      case RENDERER_STORAGE: return keepStorage(string);
#endif
    }
  });
}

static void logLine(int level, const char *line) {
  static os_log_t log;
  static dispatch_once_t once;
  dispatch_once(&once, ^{
    log = os_log_create("io.github.aiostreams.renderer", "renderer");
  });
  os_log_type_t type = level == 1 ? OS_LOG_TYPE_ERROR : level == 2 ? OS_LOG_TYPE_DEFAULT : OS_LOG_TYPE_INFO;
  os_log_with_type(log, type, "%{public}s", line);
}

+ (NSDictionary<NSString *, id> *)logToFolder:(NSString *)folder {
  const char *report = renderer_log_to(folder.fileSystemRepresentation, logLine);
  if (!report) return nil;
  return [NSJSONSerialization JSONObjectWithData:[NSData dataWithBytes:report length:strlen(report)] options:0 error:nil];
}

- (void)startFolder:(NSString *)folder address:(NSString *)address port:(NSString *)port startScript:(NSString *)startScript {
  // To the system's log alone where the app gave no folder.
  renderer_log_to(NULL, logLine);
  UIScreen *screen = UIScreen.mainScreen;
  self.layer.contentsScale = screen.nativeScale;
  self.layer.opaque = !_seeThrough;
  _timed = (TimedLayer *)self.layer;
  _surface = [[AngleSurface alloc] initWithLayer:_timed];
  __weak RendererView *weakSelf = self;
  _turns = [[DisplayTurns alloc] initWithChange:^(float refreshRate) {
    RendererView *view = weakSelf;
    if (view && view->_renderer) renderer_refresh_rate(view->_renderer, refreshRate);
  }];
  _held = [NSMutableDictionary dictionary];
  _ids = [NSMapTable strongToStrongObjectsMapTable];
#if !TARGET_OS_TV
  self.multipleTouchEnabled = YES;
#endif
  _shape = [self shape];
#if TARGET_OS_TV
  _grid = [[FocusGrid alloc] initWithFrame:self.bounds];
  _grid.autoresizingMask = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
  _grid.onStep = ^(UIFocusHeading heading) {
    [weakSelf step:heading];
  };
  _grid.quiet = _seeThrough;
  [self addSubview:_grid];
#else
  _input = [[FieldInput alloc] initWithEdit:^(int kind, uint32_t a, uint32_t b, NSString *text) {
    RendererView *view = weakSelf;
    if (view && view->_renderer) renderer_edit(view->_renderer, kind, a, b, text.UTF8String);
  }];
  _input.frame = self.bounds;
  [self addSubview:_input];
  // A tap on the status bar scrolls the window's one scroll view with scrollsToTop, if it isn't at its top already.
  _statusBarTaps = [[UIScrollView alloc] initWithFrame:CGRectMake(0, 0, 1, 1)];
  _statusBarTaps.contentSize = CGSizeMake(1, 2);
  _statusBarTaps.contentOffset = CGPointMake(0, 1);
  _statusBarTaps.scrollsToTop = YES;
  _statusBarTaps.userInteractionEnabled = NO;
  _statusBarTaps.delegate = self;
  [self addSubview:_statusBarTaps];
  [self addGestureRecognizer:[[UIHoverGestureRecognizer alloc] initWithTarget:self action:@selector(hovered:)]];
  UIPanGestureRecognizer *scroll = [[UIPanGestureRecognizer alloc] initWithTarget:self action:@selector(scrolled:)];
  // A trackpad's or a mouse's scrolling alone, not a finger on the screen.
  scroll.allowedScrollTypesMask = UIScrollTypeMaskAll;
  scroll.maximumNumberOfTouches = 0;
  [self addGestureRecognizer:scroll];
#endif

  NSFileManager *files = NSFileManager.defaultManager;
  NSURL *caches = [files URLForDirectory:NSCachesDirectory inDomain:NSUserDomainMask appropriateForURL:nil create:YES error:nil];
#if TARGET_OS_TV
  NSURL *saved = caches;
  NSString *keptStorage = [NSUserDefaults.standardUserDefaults stringForKey:kStorageKey];
#else
  NSURL *saved = [files URLForDirectory:NSApplicationSupportDirectory inDomain:NSUserDomainMask appropriateForURL:nil create:YES error:nil];
  NSString *keptStorage = nil;
#endif
  NSURL *cache = [caches URLByAppendingPathComponent:@"renderer"], *data = [saved URLByAppendingPathComponent:@"page"];
  for (NSURL *url in @[ cache, data ]) [files createDirectoryAtURL:url withIntermediateDirectories:YES attributes:nil error:nil];

  RendererStart start = {
      .folder = folder.fileSystemRepresentation,
      .address = address.UTF8String,
      .start_script = startScript.UTF8String,
      .port = port.UTF8String,
#if TARGET_OS_TV
      .user_agent = "Mozilla/5.0 (Apple TV; CPU OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) AIOStreams",
#else
      .user_agent = "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) AIOStreams",
#endif
      .language = NSLocale.preferredLanguages.firstObject.UTF8String ?: "en",
      .cache = cache.fileSystemRepresentation,
      .data = data.fileSystemRepresentation,
      .kept_storage = keptStorage.UTF8String,
      .shape = _shape,
      .pointer = TARGET_OS_TV ? 0 : 1,
      .is_inspectable = _inspectable,
      .is_see_through = _seeThrough,
      .reduced_motion = UIAccessibilityIsReduceMotionEnabled(),
      .more_contrast = UIAccessibilityDarkerSystemColorsEnabled(),
      .screen = {(__bridge void *)self, attachSurface, detachSurface, swapSurface, shownFrames, functionNamed},
  };
  _renderer = renderer_start(&start, tell, (__bridge void *)self);

  NSNotificationCenter *center = NSNotificationCenter.defaultCenter;
  [center addObserver:self selector:@selector(enteringForeground) name:UIApplicationWillEnterForegroundNotification object:nil];
  [center addObserver:self selector:@selector(enteredBackground) name:UIApplicationDidEnterBackgroundNotification object:nil];
  [center addObserver:self selector:@selector(trimMemory) name:UIApplicationDidReceiveMemoryWarningNotification object:nil];
  [center addObserver:self selector:@selector(sceneEnded:) name:UISceneDidDisconnectNotification object:nil];
  for (NSNotificationName name in @[ UIAccessibilityReduceMotionStatusDidChangeNotification, UIAccessibilityDarkerSystemColorsStatusDidChangeNotification ])
    [center addObserver:self selector:@selector(prefer) name:name object:nil];
#if !TARGET_OS_TV
  [center addObserver:self selector:@selector(keyboardMoved:) name:UIKeyboardWillChangeFrameNotification object:nil];
#endif
}

- (RendererShape)shape {
  UIScreen *screen = UIScreen.mainScreen;
#if TARGET_OS_TV
  // A TV's page is 720 CSS pixels tall, and keeps its own distance from the edges.
  CGSize size = screen.nativeBounds.size;
  return (RendererShape){(uint32_t)size.width, (uint32_t)size.height, (float)(size.height / 720), {0}};
#else
  CGFloat scale = screen.nativeScale;
  CGSize size = self.bounds.size;
  UIEdgeInsets safe = self.safeAreaInsets;
  return (RendererShape){(uint32_t)round(size.width * scale), (uint32_t)round(size.height * scale), (float)scale,
                         {safe.top * scale, safe.right * scale, safe.bottom * scale, safe.left * scale}, _keyboard * scale};
#endif
}

#if !TARGET_OS_TV
- (void)keyboardMoved:(NSNotification *)note {
  CGRect frame = [note.userInfo[UIKeyboardFrameEndUserInfoKey] CGRectValue];
  CGRect covered = CGRectIntersection(self.bounds, [self convertRect:frame fromCoordinateSpace:UIScreen.mainScreen.coordinateSpace]);
  _keyboard = CGRectIsEmpty(covered) ? 0 : CGRectGetMaxY(self.bounds) - CGRectGetMinY(covered);
  [self reshape];
}
#endif

- (void)layoutSubviews {
  [super layoutSubviews];
  [self reshape];
  if (self.window) [self attach];
}

- (void)safeAreaInsetsDidChange {
  [super safeAreaInsetsDidChange];
  [self reshape];
}

- (void)reshape {
  if (!_renderer) return;
  RendererShape next = [self shape];
  if (memcmp(&next, &_shape, sizeof next) == 0) return;
  BOOL isResized = next.width != _shape.width || next.height != _shape.height;
  _shape = next;
  // The layer's storage is made again for another size.
  if (isResized) [self detach];
  renderer_resize(_renderer, next);
  if (isResized && self.window) [self attach];
}

static int kindOf(UITouch *touch) {
#if !TARGET_OS_TV
  if (touch.type == UITouchTypeIndirectPointer) return RENDERER_MOUSE;
  if (touch.type == UITouchTypePencil) return RENDERER_PEN;
#endif
  return RENDERER_FINGER;
}

- (void)send:(NSSet<UITouch *> *)touches as:(int)phase in:(UIEvent *)event {
  if (!_renderer) return;
  CGFloat scale = _shape.scale;
  NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
  for (UITouch *touch in touches) {
    if (phase == RENDERER_DOWN) [_ids setObject:@(_lastId++) forKey:touch];
    int kind = kindOf(touch);
    uint32_t buttons = phase == RENDERER_DOWN || phase == RENDERER_MOVE;
#if !TARGET_OS_TV
    if (kind == RENDERER_MOUSE) buttons = (uint32_t)event.buttonMask;
#endif
    CGPoint at = [touch locationInView:self];
    renderer_pointer(_renderer, [_ids objectForKey:touch].unsignedIntValue, kind, phase, at.x * scale, at.y * scale, buttons,
                     now - touch.timestamp);
    if (phase >= RENDERER_UP) [_ids removeObjectForKey:touch];
  }
}

- (void)touchesBegan:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
  [self send:touches as:RENDERER_DOWN in:event];
}

- (void)touchesMoved:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
  [self send:touches as:RENDERER_MOVE in:event];
}

- (void)touchesEnded:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
  [self send:touches as:RENDERER_UP in:event];
}

- (void)touchesCancelled:(NSSet<UITouch *> *)touches withEvent:(UIEvent *)event {
  [self send:touches as:RENDERER_CANCEL in:event];
}

#if !TARGET_OS_TV
- (void)hovered:(UIHoverGestureRecognizer *)hover {
  if (!_renderer) return;
  BOOL isOver = hover.state == UIGestureRecognizerStateBegan || hover.state == UIGestureRecognizerStateChanged;
  CGPoint at = [hover locationInView:self];
  renderer_pointer(_renderer, 0, RENDERER_MOUSE, isOver ? RENDERER_MOVE : RENDERER_LEAVE, at.x * _shape.scale, at.y * _shape.scale, 0, 0);
}

- (void)scrolled:(UIPanGestureRecognizer *)scroll {
  if (!_renderer) return;
  CGPoint by = [scroll translationInView:self], at = [scroll locationInView:self];
  [scroll setTranslation:CGPointZero inView:self];
  CGFloat scale = _shape.scale;
  renderer_wheel(_renderer, at.x * scale, at.y * scale, -by.x * scale, -by.y * scale);
}
#endif

- (void)attach {
  if (!_renderer || _isAttached) return;
  _isAttached = YES;
  // The layer has to be on the screen before another thread asks it for storage.
  [CATransaction flush];
  renderer_attach(_renderer, _turns.refreshRate);
}

- (void)detach {
  if (!_renderer || !_isAttached) return;
  _isAttached = NO;
  renderer_detach(_renderer);
}

- (void)enteringForeground {
  if (_renderer) renderer_hidden(_renderer, false);
  [self attach];
}

- (void)enteredBackground {
  if (_renderer) renderer_hidden(_renderer, true);
  [self detach];
}

- (void)prefer {
  if (_renderer) renderer_prefer(_renderer, UIAccessibilityIsReduceMotionEnabled(), UIAccessibilityDarkerSystemColorsEnabled());
}

- (void)trimMemory {
  if (_renderer) renderer_trim_memory(_renderer);
}

- (void)sceneEnded:(NSNotification *)note {
  if (note.object == self.window.windowScene) [self stop];
}

- (void)send:(NSString *)message {
  if (_renderer) renderer_post(_renderer, message.UTF8String);
}

- (void)setSeeThrough:(BOOL)seeThrough {
  _seeThrough = seeThrough;
  self.layer.opaque = !seeThrough;
#if TARGET_OS_TV
  // Focus sounds mix into what plays beneath, which breaks audio passed through to a receiver.
  _grid.quiet = seeThrough;
#endif
  if (_renderer) renderer_see_through(_renderer, seeThrough);
}

- (void)cut:(CGRect)hole topRadius:(CGFloat)topRadius bottomRadius:(CGFloat)bottomRadius {
  if (!_renderer) return;
  CGRect area = CGRectIsNull(hole) ? CGRectZero : hole;
  CGFloat scale = self.layer.contentsScale;
  renderer_cut(_renderer, area.origin.x * scale, area.origin.y * scale, area.size.width * scale, area.size.height * scale,
               topRadius * scale, bottomRadius * scale);
}

- (void)stop {
  if (!_renderer) return;
  [NSNotificationCenter.defaultCenter removeObserver:self];
  [self detach];
  renderer_stop(_renderer);
  _renderer = NULL;
  [_turns stop];
}

/// As `KeyboardEvent.key` and `keyCode` have it.
static NSString *nameOf(UIPress *press, uint32_t *code) {
  switch (press.key.keyCode) {
    case UIKeyboardHIDUsageKeyboardReturnOrEnter: return *code = 13, @"Enter";
    case UIKeyboardHIDUsageKeyboardEscape: return *code = 27, @"Escape";
    case UIKeyboardHIDUsageKeyboardDeleteOrBackspace: return *code = 8, @"Backspace";
    case UIKeyboardHIDUsageKeyboardDeleteForward: return *code = 46, @"Delete";
    case UIKeyboardHIDUsageKeyboardTab: return *code = 9, @"Tab";
    case UIKeyboardHIDUsageKeyboardHome: return *code = 36, @"Home";
    case UIKeyboardHIDUsageKeyboardEnd: return *code = 35, @"End";
    default: break;
  }
  switch (press.type) {
    case UIPressTypeUpArrow: return *code = 38, @"ArrowUp";
    case UIPressTypeDownArrow: return *code = 40, @"ArrowDown";
    case UIPressTypeLeftArrow: return *code = 37, @"ArrowLeft";
    case UIPressTypeRightArrow: return *code = 39, @"ArrowRight";
    case UIPressTypeSelect: return *code = 13, @"Enter";
    case UIPressTypeMenu: return *code = 27, @"GoBack";
    case UIPressTypePlayPause: return *code = 179, @"MediaPlayPause";
#if TARGET_OS_TV
    case UIPressTypePageUp: return *code = 33, @"PageUp";
    case UIPressTypePageDown: return *code = 34, @"PageDown";
#endif
    default: break;
  }
  NSString *typed = press.key.charactersIgnoringModifiers;
  if (typed.length != 1) return nil;
  unichar c = [typed.uppercaseString characterAtIndex:0];
  *code = c < 128 && isalnum(c) ? c : 0;
  return typed;
}

/// As `Key::modifiers` has them.
static uint32_t modifiersOf(UIKey *key) {
  UIKeyModifierFlags flags = key.modifierFlags;
  return (flags & UIKeyModifierShift ? 1 : 0) | (flags & UIKeyModifierControl ? 2 : 0) | (flags & UIKeyModifierAlternate ? 4 : 0) |
         (flags & UIKeyModifierCommand ? 8 : 0);
}

- (BOOL)take:(UIPress *)press isDown:(BOOL)isDown {
#if TARGET_OS_TV
  // The full-screen keyboard's presses are its own, and the grid turns arrows into the page's.
  BOOL isArrow = press.type == UIPressTypeUpArrow || press.type == UIPressTypeDownArrow || press.type == UIPressTypeLeftArrow ||
                 press.type == UIPressTypeRightArrow;
  if (_typing.isFirstResponder || isArrow) return YES;
#else
  // A keyboard types into the focused field through UIKit.
  if (_input.isFirstResponder && press.key) return NO;
#endif
  uint32_t code = 0, modifiers = modifiersOf(press.key);
  NSString *name = nameOf(press, &code);
  if (!name || !_renderer) return NO;
  NSNumber *key = @(press.key ? press.key.keyCode : press.type);
  [_held[key] invalidate];
  _held[key] = nil;
  renderer_key(_renderer, name.UTF8String, code, isDown, 0, modifiers);
  if (!isDown) return YES;
  // The system tells of one press however long it is held.
  Renderer *renderer = _renderer;
  __block uint32_t repeats = 0;
  NSTimer *timer = [[NSTimer alloc] initWithFireDate:[NSDate dateWithTimeIntervalSinceNow:kRepeatDelay]
                                            interval:kRepeatInterval
                                             repeats:YES
                                               block:^(NSTimer *t) {
                                                 renderer_key(renderer, name.UTF8String, code, true, ++repeats, modifiers);
                                               }];
  [NSRunLoop.mainRunLoop addTimer:timer forMode:NSRunLoopCommonModes];
  _held[key] = timer;
  return YES;
}

- (void)showField:(NSDictionary *)field {
  _field = [field isKindOfClass:NSDictionary.class] ? field : nil;
#if TARGET_OS_TV
  if (!_field) [_typing resignFirstResponder];
#else
  [_input takeField:_field scale:self.layer.contentsScale];
#endif
}

- (void)showKeyboard:(BOOL)shows {
#if TARGET_OS_TV
  if (!shows || !_field) return (void)[_typing resignFirstResponder];
  if (!_typing) {
    _typing = [[UITextField alloc] initWithFrame:CGRectMake(-100, -100, 10, 10)];
    _typing.delegate = self;
    _typing.autocapitalizationType = UITextAutocapitalizationTypeNone;
    _typing.autocorrectionType = UITextAutocorrectionTypeNo;
    [_typing addTarget:self action:@selector(typed) forControlEvents:UIControlEventEditingChanged];
  }
  NSString *kind = _field[@"kind"], *mode = _field[@"mode"];
  NSString *typed = [mode length] ? mode : kind;
  _typing.text = _field[@"text"];
  _typing.secureTextEntry = [kind isEqual:@"password"];
  _typing.textContentType = FieldContentType(_field[@"autocomplete"], kind);
  _typing.keyboardType = [typed isEqual:@"url"] ? UIKeyboardTypeURL
                         : [typed isEqual:@"email"] ? UIKeyboardTypeEmailAddress
                         : [@[ @"numeric", @"number", @"decimal" ] containsObject:typed] ? UIKeyboardTypeNumberPad
                                                                                       : UIKeyboardTypeDefault;
  // In the view only while in use, or the remote's focus would land on it.
  [self addSubview:_typing];
  [_typing becomeFirstResponder];
#else
  if (shows) [_input becomeFirstResponder];
  else [_input resignFirstResponder];
#endif
}

#if TARGET_OS_TV
- (void)typed {
  if (_renderer) renderer_edit(_renderer, RENDERER_SET_TEXT, 0, 0, (_typing.text ?: @"").UTF8String);
}

- (BOOL)textFieldShouldReturn:(UITextField *)field {
  _isDone = YES;
  [field resignFirstResponder];
  return NO;
}

// Done only acts once the text is in: that can move the page to another field, which would take text sent after it.
- (void)textFieldDidEndEditing:(UITextField *)field {
  BOOL isDone = _isDone;
  _isDone = NO;
  [self typed];
  [field removeFromSuperview];
  if (!_renderer) return;
  renderer_keyboard_closed(_renderer);
  if (isDone && ![_field[@"kind"] isEqual:@"textarea"]) renderer_edit(_renderer, RENDERER_ACTION, 0, 0, "");
}

static const char *keyOfHeading(UIFocusHeading heading, uint32_t *code) {
  if (heading & UIFocusHeadingUp) return *code = 38, "ArrowUp";
  if (heading & UIFocusHeadingDown) return *code = 40, "ArrowDown";
  if (heading & UIFocusHeadingLeft) return *code = 37, "ArrowLeft";
  if (heading & UIFocusHeadingRight) return *code = 39, "ArrowRight";
  return NULL;
}

// Each step is a press of its own, as the page may drop a held key's quick repeats.
- (void)step:(UIFocusHeading)heading {
  uint32_t code = 0;
  const char *key = keyOfHeading(heading, &code);
  if (!key || !_renderer) return;
  renderer_key(_renderer, key, code, true, 0, 0);
  renderer_key(_renderer, key, code, false, 0, 0);
}
#endif

- (void)showMenu:(NSString *)area {
#if !TARGET_OS_TV
  NSArray<NSString *> *parts = [area componentsSeparatedByString:@" "];
  CGFloat scale = self.layer.contentsScale;
  CGRect beside = parts.count == 4 ? CGRectMake(parts[0].doubleValue / scale, parts[1].doubleValue / scale,
                                                parts[2].doubleValue / scale, parts[3].doubleValue / scale)
                                   : CGRectNull;
  [_input showMenuBeside:beside];
#endif
}

- (void)copyText:(NSString *)text {
#if !TARGET_OS_TV
  UIPasteboard.generalPasteboard.string = text;
#endif
}

- (void)paste {
#if !TARGET_OS_TV
  if (_renderer) renderer_pasted(_renderer, UIPasteboard.generalPasteboard.string.UTF8String);
#endif
}

- (void)pickFiles:(NSString *)accept multiple:(BOOL)multiple {
#if !TARGET_OS_TV
  NSMutableArray<UTType *> *types = [NSMutableArray array];
  NSDictionary<NSString *, UTType *> *families = @{ @"image/*" : UTTypeImage, @"video/*" : UTTypeMovie, @"audio/*" : UTTypeAudio, @"text/*" : UTTypeText };
  for (NSString *part in [accept componentsSeparatedByString:@","]) {
    NSString *name = [part stringByTrimmingCharactersInSet:NSCharacterSet.whitespaceCharacterSet].lowercaseString;
    UTType *type = families[name] ?: [name hasPrefix:@"."] ? [UTType typeWithFilenameExtension:[name substringFromIndex:1]] : [UTType typeWithMIMEType:name];
    if (type) [types addObject:type];
  }
  UIDocumentPickerViewController *picker = [[UIDocumentPickerViewController alloc] initForOpeningContentTypes:types.count ? types : @[ UTTypeItem ]
                                                                                                       asCopy:YES];
  picker.allowsMultipleSelection = multiple;
  picker.delegate = self;
  UIViewController *top = self.window.rootViewController;
  while (top.presentedViewController) top = top.presentedViewController;
  [top presentViewController:picker animated:YES completion:nil];
#endif
}

#if !TARGET_OS_TV
- (BOOL)scrollViewShouldScrollToTop:(UIScrollView *)scrollView {
  if (_renderer) renderer_scroll_to_top(_renderer);
  return NO;
}

- (void)documentPicker:(UIDocumentPickerViewController *)picker didPickDocumentsAtURLs:(NSArray<NSURL *> *)urls {
  [self sendPicked:urls];
}

- (void)documentPickerWasCancelled:(UIDocumentPickerViewController *)picker {
  [self sendPicked:@[]];
}

- (void)sendPicked:(NSArray<NSURL *> *)urls {
  if (!_renderer) return;
  NSMutableArray<NSData *> *contents = [NSMutableArray array];
  NSMutableArray<NSString *> *names = [NSMutableArray array], *types = [NSMutableArray array];
  for (NSURL *url in urls) {
    NSData *data = [NSData dataWithContentsOfURL:url];
    if (!data) continue;
    [contents addObject:data];
    [names addObject:url.lastPathComponent];
    [types addObject:[UTType typeWithFilenameExtension:url.pathExtension].preferredMIMEType ?: @""];
  }
  NSUInteger count = contents.count, room = MAX(count, 1);
  const char *nameList[room], *typeList[room];
  const uint8_t *bytes[room];
  uint64_t lengths[room];
  for (NSUInteger i = 0; i < count; i++) {
    nameList[i] = names[i].UTF8String;
    typeList[i] = types[i].UTF8String;
    bytes[i] = contents[i].bytes;
    lengths[i] = contents[i].length;
  }
  renderer_picked(_renderer, (uint32_t)count, nameList, typeList, bytes, lengths);
}
#endif

@end
