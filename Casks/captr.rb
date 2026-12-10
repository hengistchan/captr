cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.12"
  sha256 arm:   "44dea4e82dc04b3b913c03d621959a0d162fc9ef4b4aea116ff71c5a74f7c3a9",
         intel: "7cfcd82d8f67aa2b464c0577c50771294405147c2dec5f575bf279d8da230fb7"

  url "https://github.com/hengistchan/captr/releases/download/v#{version}/Captr-v#{version}-macos-#{arch}.dmg"
  name "Captr"
  desc "Ultra-fast GPU-accelerated screenshot and screen recording app built with Rust and GPUI"
  homepage "https://github.com/hengistchan/captr"

  depends_on macos: :sequoia

  app "Captr.app"

  postflight do
    system_command "/usr/bin/xattr",
                   args: ["-cr", "#{appdir}/Captr.app"]
  end

  zap trash: [
    "~/Library/Application Support/Captr",
    "~/Library/Preferences/com.captr.app.plist",
  ]
end
