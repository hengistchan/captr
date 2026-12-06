cask "captr" do
  arch arm: "arm64", intel: "c85a2164131993390b5d787a8b1dd23f10857d896bbd2704864c956e4c405a43"

  version "0.0.6"
  sha256 arm:   "1d640a8c15ffdcf20c307acfcd7a83956a0cf4215ce791173d5044859ea2e409",
         intel: "f67a212d5ace26f2377993092776c3eb82caa99e293da0338f113a0c5597fd67"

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
