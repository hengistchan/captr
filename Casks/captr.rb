cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.8"
  sha256 arm:   "abd02bffe35689aee39e2fcef4b6e55697297c47dd6868fd63183abfe4ed5432",
         intel: "2e54cf1fdd4577155178383b538be96c9ac16e84b53e028c8fe51dc13292150d"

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
