cask "captr" do
  arch arm: "arm64", intel: "x64"

  version "0.0.7"
  sha256 arm:   "4f0c58d8ce65d0df9077b790bd39534966ad7acd7b82ca0a795c78f6399e5bf1",
         intel: "dd3ad215e15bb2b7e7ef1f4f3acd12bd11b9212eb984ccf19a2ae660b7d23d90"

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
