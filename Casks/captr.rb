cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.4"
  sha256 arm:   "f970431c874d370188d25e5fe7494eeee5adb8a8a19fbcd5466d5031e3ca8fc0",
         intel: "038ee9f1f2ecbed41d5fb66de16f05db22eb9a1ba84b339c71f17c43aea7e86a"

  url "https://github.com/hengistchan/captr/releases/download/v#{version}/Captr-v#{version}-macos-#{arch}.dmg"
  name "Captr"
  desc "Ultra-fast GPU-accelerated screenshot and screen recording app built with Rust and GPUI"
  homepage "https://github.com/hengistchan/captr"

  depends_on macos: ">= :sequoia"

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
