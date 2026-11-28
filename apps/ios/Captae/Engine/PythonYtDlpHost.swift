// iOS 完整版（M6，docs/IOS-FULL.md）：yt-dlp 的宿主实现——在 App 进程里嵌 CPython 跑 yt-dlp。
// 只在 CAPTAE_FULL 构建里编译；上架版没有这个文件里的任何东西。
//
// 做法（从在 iOS 上真跑通 yt-dlp 的项目学的，见设计文档）：
// - iOS 起不了子进程（CPython 自己都会报 "ios does not support processes"），所以解释器只能
//   嵌进 App 进程：BeeWare Python-Apple-support 的 Python.xcframework（CPython 3.13，PEP 730）。
// - yt-dlp 是纯 Python：官方 zipapp（yt-dlp.pyz）放进 sys.path 就能 import，不用装 pip 包。
// - 标准库、二进制模块、CA 包由 scripts/install-python-stdlib.sh 在构建时装进 App：
//   PYTHONHOME 指到包里的 python-home，SSL_CERT_FILE 指到 cacert.pem。
// - 这里只调 captae_ytdlp.py 的 probe()（只读信息、不下载），下载由 Rust 核心的直链引擎做。
#if CAPTAE_FULL
  import CaptaeKit
  import Foundation
  import Python

  /// Rust 核心的 YtDlpHost（UniFFI 外部接口）：probe 在一条专用串行队列上跑，
  /// 解释器整个 App 生命周期只启动一次（CPython 不支持反复初始化）。
  final class PythonYtDlpHost: YtDlpHost {
    private let queue = DispatchQueue(label: "app.captae.python")
    // 这两个只在 queue 里读写（probeLocked → startIfNeeded），串行队列就是锁；
    // UniFFI 的协议要求 Sendable，Swift 6 不认口头保证，用 nonisolated(unsafe) 明示
    nonisolated(unsafe) private var started = false
    nonisolated(unsafe) private var startError: String?

    func probe(url: String) throws -> String {
      try queue.sync { try probeLocked(url: url) }
    }

    // MARK: 解释器启动

    private func startIfNeeded() throws {
      if started { return }
      if let startError { throw Self.fail(startError) }
      do {
        try start()
        started = true
      } catch {
        startError = (error as? LocalizedError)?.errorDescription ?? "\(error)"
        throw error
      }
    }

    private func start() throws {
      let bundle = Bundle.main.bundlePath
      let home = bundle + "/python-home"
      let pyz = bundle + "/yt-dlp.pyz"
      guard FileManager.default.fileExists(atPath: home + "/lib"),
        FileManager.default.fileExists(atPath: pyz),
        FileManager.default.fileExists(atPath: bundle + "/captae_ytdlp.py")
      else {
        throw Self.fail(String(localized: "完整版的 Python 组件没装进 App（构建时要先跑 fetch-python-ios.sh）"))
      }
      setenv("PYTHONHOME", home, 1)
      setenv("PYTHONPATH", bundle, 1)
      setenv("PYTHONDONTWRITEBYTECODE", "1", 1)  // App 包只读，不能写 .pyc
      setenv("PYTHONUTF8", "1", 1)
      setenv("CAPTAE_YTDLP_PYZ", pyz, 1)
      setenv("SSL_CERT_FILE", bundle + "/cacert.pem", 1)
      Py_Initialize()
      guard Py_IsInitialized() != 0 else {
        throw Self.fail(String(localized: "Python 解释器没能启动"))
      }
      // 主线程的 GIL 放掉，之后每次调用自己 PyGILState_Ensure
      PyEval_SaveThread()
    }

    // MARK: 调 captae_ytdlp.probe

    private func probeLocked(url: String) throws -> String {
      try startIfNeeded()
      let gil = PyGILState_Ensure()
      defer { PyGILState_Release(gil) }

      guard let module = PyImport_ImportModule("captae_ytdlp") else {
        throw Self.fail(String(localized: "yt-dlp 桥没能加载：\(Self.pythonError())"))
      }
      defer { Py_DecRef(module) }
      guard let fn = PyObject_GetAttrString(module, "probe") else {
        throw Self.fail(String(localized: "yt-dlp 桥里没有 probe：\(Self.pythonError())"))
      }
      defer { Py_DecRef(fn) }
      // PyTuple_Pack 是 C 的可变参数函数，Swift 调不了，用 PyTuple_New + SetItem（后者接管引用）
      guard let args = PyTuple_New(1), let arg = PyUnicode_FromString(url) else {
        throw Self.fail(Self.pythonError())
      }
      PyTuple_SetItem(args, 0, arg)
      defer { Py_DecRef(args) }
      guard let result = PyObject_CallObject(fn, args) else {
        // yt-dlp 自己的报错（要登录、地区限制、视频删除……）原文带回去给界面
        throw Self.fail(Self.pythonError())
      }
      defer { Py_DecRef(result) }
      guard let cstr = PyUnicode_AsUTF8(result) else {
        throw Self.fail(String(localized: "yt-dlp 返回的不是文字"))
      }
      return String(cString: cstr)
    }

    /// 当前 Python 异常转成一句话（取异常值的文字表示，清掉异常状态）
    private static func pythonError() -> String {
      var type: UnsafeMutablePointer<PyObject>?
      var value: UnsafeMutablePointer<PyObject>?
      var tb: UnsafeMutablePointer<PyObject>?
      PyErr_Fetch(&type, &value, &tb)
      defer {
        if let type { Py_DecRef(type) }
        if let value { Py_DecRef(value) }
        if let tb { Py_DecRef(tb) }
      }
      guard let value, let str = PyObject_Str(value) else { return String(localized: "未知错误") }
      defer { Py_DecRef(str) }
      guard let cstr = PyUnicode_AsUTF8(str) else { return String(localized: "未知错误") }
      return String(cString: cstr)
    }

    private static func fail(_ message: String) -> MobileError {
      .Failed(
        detail: MobileFailure(
          code: "ytdlp", message: message, action: "none", raw: message, site: nil, reason: nil, brief: nil,
          startsAt: nil))
    }
  }
#endif
