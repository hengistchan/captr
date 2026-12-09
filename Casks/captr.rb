cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.11"
  sha256 arm:   "ca3b8727aad28a14ae35b6433c7c8512c880b7ba6e19021f2a661549fb1c8123",
         intel: "2f9d1e5e1becd6875fbbd67b52006f615704a1300d6fd5b2d6b7ab57c838848d"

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
