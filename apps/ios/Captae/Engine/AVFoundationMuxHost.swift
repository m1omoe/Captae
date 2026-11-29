// iOS 完整版（M6，docs/IOS-FULL.md）：合并的宿主实现——用 AVFoundation 把分开的
// 视频、音频流无损封装成一个 MP4。只在 CAPTAE_FULL 构建里编译。
//
// 为什么不用 ffmpeg：passthrough 导出就是流复制、不转码（等同 ffmpeg -c copy），
// AVFoundation 是系统框架，零依赖、零体积。代价是只吃 MP4 容器的 H.264 + AAC，
// 所以能合并的格式在 Python 桥（captae_ytdlp.py）那边已经筛过，走到这里的都合得了。
#if CAPTAE_FULL
  import AVFoundation
  import CaptaeKit
  import Foundation

  /// Rust 核心的 MuxHost（UniFFI 外部接口）：mux 是同步接口（Rust 在 blocking 线程上调），
  /// 导出本身是异步的，这里用信号量等它做完。
  final class AVFoundationMuxHost: MuxHost {
    func mux(video: String, audio: String, out: String) throws {
      let box = ErrorBox()
      let done = DispatchSemaphore(value: 0)
      Task {
        do {
          try await Self.export(videoPath: video, audioPath: audio, outPath: out)
        } catch {
          box.error = error
        }
        done.signal()
      }
      done.wait()
      if let error = box.error { throw error }
    }

    private static func export(videoPath: String, audioPath: String, outPath: String) async throws {
      let videoAsset = AVURLAsset(url: URL(fileURLWithPath: videoPath))
      let audioAsset = AVURLAsset(url: URL(fileURLWithPath: audioPath))
      let composition = AVMutableComposition()

      guard let srcVideo = try await videoAsset.loadTracks(withMediaType: .video).first,
        let dstVideo = composition.addMutableTrack(
          withMediaType: .video, preferredTrackID: kCMPersistentTrackID_Invalid)
      else {
        throw fail(String(localized: "合并失败：视频文件里没有画面轨道"))
      }
      let videoDuration = try await videoAsset.load(.duration)
      try dstVideo.insertTimeRange(CMTimeRange(start: .zero, duration: videoDuration), of: srcVideo, at: .zero)
      dstVideo.preferredTransform = try await srcVideo.load(.preferredTransform)

      guard let srcAudio = try await audioAsset.loadTracks(withMediaType: .audio).first,
        let dstAudio = composition.addMutableTrack(
          withMediaType: .audio, preferredTrackID: kCMPersistentTrackID_Invalid)
      else {
        throw fail(String(localized: "合并失败：音频文件里没有声音轨道"))
      }
      let audioDuration = try await audioAsset.load(.duration)
      try dstAudio.insertTimeRange(CMTimeRange(start: .zero, duration: audioDuration), of: srcAudio, at: .zero)

      guard let session = AVAssetExportSession(asset: composition, presetName: AVAssetExportPresetPassthrough) else {
        throw fail(String(localized: "合并失败：建不了导出会话"))
      }
      session.shouldOptimizeForNetworkUse = true  // moov 前置，边下边播、秒开
      try? FileManager.default.removeItem(atPath: outPath)
      do {
        try await session.export(to: URL(fileURLWithPath: outPath), as: .mp4)
      } catch {
        throw fail(String(localized: "合并失败：\(error.localizedDescription)"))
      }
    }

    private static func fail(_ message: String) -> MobileError {
      .Failed(
        detail: MobileFailure(
          code: "mux", message: message, action: "none", raw: message, site: nil, reason: nil, brief: nil,
          startsAt: nil))
    }

    /// 把异步导出的错误带回同步的 mux（写在 Task 里、读在信号量之后，天然有序）
    private final class ErrorBox: @unchecked Sendable {
      var error: Error?
    }
  }
#endif
