cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.9"
  sha256 arm:   "2787844822aea9837eca0ed28c055bba0edbbcc7e57918a5c7018a55293df278",
         intel: "fb7affd6bd1003606a6e186441f24dd16f3b2b76c1d1494ee1c700105f5c8a3f"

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
