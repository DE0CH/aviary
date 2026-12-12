import ObjectiveC.runtime
import UIKit

/// Workaround for React Native 0.86.3's `RCTViewComponentView.prepareForRecycle` resetting
/// `_layoutMetrics = {}` instead of `EmptyLayoutMetrics` without clearing `self.hidden = NO`.
/// When a view unmounts while `isHidden == true` (e.g. `display: "none"`), Fabric returns it to
/// the global recycling pool still hidden, and subsequent views that dequeue it skip updating
/// `self.hidden` because `DisplayType::Flex == DisplayType::Flex`.
///
/// Installed once via Objective-C method replacement so it runs even when CocoaPods links prebuilt
/// `React.xcframework` (`RCT_USE_PREBUILT_RNCORE != 0`).
/// Remove once React Native ships the upstream `_layoutMetrics = EmptyLayoutMetrics` fix.
enum FabricRecycleHiddenGuard {
  private static let installed: Void = {
    let selector = NSSelectorFromString("prepareForRecycle")
    guard
      let cls: AnyClass = NSClassFromString("RCTViewComponentView"),
      let method = class_getInstanceMethod(cls, selector)
    else {
      return
    }
    let originalIMP = method_getImplementation(method)
    typealias OriginalFn = @convention(c) (AnyObject, Selector) -> Void
    let original = unsafeBitCast(originalIMP, to: OriginalFn.self)
    let block: @convention(block) (AnyObject) -> Void = { obj in
      original(obj, selector)
      if Thread.isMainThread {
        MainActor.assumeIsolated {
          if let view = obj as? UIView, view.isHidden {
            view.isHidden = false
          }
        }
      }
    }
    method_setImplementation(method, imp_implementationWithBlock(block))
  }()

  static func installOnce() {
    _ = installed
  }
}
