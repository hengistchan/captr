cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.5"
  sha256 arm:   "2fd7770e49f457bf5a98faf594573b4aa7f412579bd996e8a6bdcfb728467931",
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
