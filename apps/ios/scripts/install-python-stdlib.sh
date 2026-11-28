#!/bin/sh
# iOS 完整版（M6）：把 CPython 标准库装进 App 包。挂在 Captae 目标的最后一个 Run Script 阶段
# （project.yml 里配，关掉「Based on dependency analysis」）。
#
# 做三件事（做法来自 BeeWare Python-Apple-support 的 USAGE.md 和 ytdlp_flutter 的同名脚本，
# 后者是 MIT 许可；这里按 Captae 的目录重写）：
#   1. 把标准库（xcframework/lib/python3.13，纯 Python 部分是各 slice 共用的）拷进 App 的
#      python-home/lib/python3.13/（PYTHONHOME 指到 python-home，BeeWare 的标准布局），
#      去掉用不上的 test、idlelib 等（约 39 MB，yt-dlp 用不到）。
#   2. 把当前 SDK 对应 slice 的二进制模块（lib-dynload/*.so）换成 Frameworks/ 里的小框架并签名：
#      iOS 只肯从 Frameworks 加载签过名的二进制模块，原地留一个 .fwork 指针文件给解释器找。
#   3. 把 yt-dlp.pyz 和 captae_ytdlp.py 拷进 App 根目录（放框架里会被 App Store 的
#      ITMS-90035 当成未签名代码拒掉，放 App 根目录没事）。
#
# 需要先跑 scripts/mobile/fetch-python-ios.sh（target/mobile/python 和 target/mobile/ytdlp）。
set -e

ROOT="$SRCROOT/../.."
XCFRAMEWORK="$ROOT/target/mobile/python/Python.xcframework"
YTDLP_PYZ="$ROOT/target/mobile/ytdlp/yt-dlp.pyz"

if [ ! -d "$XCFRAMEWORK" ]; then
  echo "error: 找不到 ${XCFRAMEWORK}，先在仓库根目录运行 scripts/mobile/fetch-python-ios.sh" >&2
  exit 1
fi
if [ ! -f "$YTDLP_PYZ" ]; then
  echo "error: 找不到 ${YTDLP_PYZ}，先在仓库根目录运行 scripts/mobile/fetch-python-ios.sh" >&2
  exit 1
fi

PYTHON_DIR=$(basename "$(ls -d "$XCFRAMEWORK"/lib/python3.* | head -1)")
BUILD_ARCH=$(echo "$ARCHS" | cut -d " " -f 1)
if [ "$EFFECTIVE_PLATFORM_NAME" = "-iphonesimulator" ]; then
  SLICE="$XCFRAMEWORK/ios-arm64_x86_64-simulator"
  PLATFORM_TAG="$BUILD_ARCH-iphonesimulator"
else
  SLICE="$XCFRAMEWORK/ios-arm64"
  PLATFORM_TAG="$BUILD_ARCH-iphoneos"
fi
DYNLOAD="$SLICE/lib-$BUILD_ARCH/$PYTHON_DIR/lib-dynload"

# 1. 标准库（纯 Python 部分）
STDLIB_DEST="$CODESIGNING_FOLDER_PATH/python-home/lib/$PYTHON_DIR"
mkdir -p "$STDLIB_DEST"
rsync -au --delete --delete-excluded \
  --exclude 'test/' --exclude 'idlelib/' --exclude 'ensurepip/' \
  --exclude 'tkinter/' --exclude 'pydoc_data/' --exclude 'turtledemo/' \
  "$XCFRAMEWORK/lib/$PYTHON_DIR/" \
  "$STDLIB_DEST/"

# 当前平台的 _sysconfigdata（sysconfig 要用）
cp "$SLICE/platform-config/$PLATFORM_TAG/"_sysconfigdata__*.py \
  "$STDLIB_DEST/"

# 2. 二进制模块 → 小框架
mkdir -p "$STDLIB_DEST/lib-dynload"
rsync -au --delete "$DYNLOAD/" "$STDLIB_DEST/lib-dynload/"

install_dylib() {
  FULL_EXT=$1
  EXT=$(basename "$FULL_EXT")
  MODULE_NAME=$(echo "$EXT" | cut -d "." -f 1)
  # Bundle ID 只允许字母数字、连字符和点：模块名里的下划线会被构建最后的 Validate 拒掉
  # （Actions #21 实测 54 个框架全挂在 app.captae.mobile._socket 这类 ID 上）。
  # 只改写 ID 用的名字（去开头下划线、中间换连字符），框架文件夹名和可执行名不动，
  # Python 靠 .fwork 指针按文件名找框架，不看 Bundle ID。
  BUNDLE_MODULE=$(echo "$MODULE_NAME" | sed 's/^_*//; s/_/-/g')
  FRAMEWORK_FOLDER="Frameworks/$MODULE_NAME.framework"
  if [ ! -d "$CODESIGNING_FOLDER_PATH/$FRAMEWORK_FOLDER" ]; then
    mkdir -p "$CODESIGNING_FOLDER_PATH/$FRAMEWORK_FOLDER"
    cat > "$CODESIGNING_FOLDER_PATH/$FRAMEWORK_FOLDER/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>$MODULE_NAME</string>
  <key>CFBundleIdentifier</key><string>$PRODUCT_BUNDLE_IDENTIFIER.$BUNDLE_MODULE</string>
  <key>CFBundleName</key><string>$MODULE_NAME</string>
  <key>CFBundlePackageType</key><string>FMWK</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>
  <key>MinimumOSVersion</key><string>13.0</string>
</dict>
</plist>
EOF
  fi
  mv "$FULL_EXT" "$CODESIGNING_FOLDER_PATH/$FRAMEWORK_FOLDER/$MODULE_NAME"
  echo "$FRAMEWORK_FOLDER/$MODULE_NAME" > "${FULL_EXT%.so}.fwork"
}

echo "把 Python 二进制模块装成框架…"
find "$STDLIB_DEST/lib-dynload" -name "*.so" | while read -r FULL_EXT; do
  install_dylib "$FULL_EXT"
done

# 模拟器构建可能没有签名身份，那边不签也能加载；真机必须签
if [ -n "${EXPANDED_CODE_SIGN_IDENTITY:-}" ]; then
  find "$CODESIGNING_FOLDER_PATH/Frameworks" -name "*.framework" -exec \
    /usr/bin/codesign --force --sign "$EXPANDED_CODE_SIGN_IDENTITY" \
    ${OTHER_CODE_SIGN_FLAGS:-} -o runtime --timestamp=none \
    --preserve-metadata=identifier,entitlements,flags \
    --generate-entitlement-der {} \;
fi

# 3. yt-dlp 和 CA 包放 App 根目录（captae_ytdlp.py 由工程的资源阶段拷，同在根目录）
cp "$YTDLP_PYZ" "$CODESIGNING_FOLDER_PATH/yt-dlp.pyz"
cp "$ROOT/target/mobile/ytdlp/cacert.pem" "$CODESIGNING_FOLDER_PATH/cacert.pem"
cp "$SRCROOT/Captae/Python/captae_ytdlp.py" "$CODESIGNING_FOLDER_PATH/captae_ytdlp.py"

echo "Python 标准库和 yt-dlp 已装进 App。"
