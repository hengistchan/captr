cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.10"
  sha256 arm:   "da1b9e076f5306740ee53a35a885e4f658a490d050a87946a497b489a20ae7f4",
         intel: "d9a6644c147a450732a6d0b205cdd8f59b247dddcdef951f7be14fbfff6c20bd"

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
