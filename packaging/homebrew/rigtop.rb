# Homebrew formula for rigtop, installed from the release binaries.
# Kept here and copied to https://github.com/akivajp/homebrew-tap for each
# release (version, URLs and sha256 from SHA256SUMS).
class Rigtop < Formula
  desc "System monitor for workstations, laptops and NAS (terminal UI and native GUI)"
  homepage "https://github.com/akivajp/rigtop"
  version "0.38.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    # Release builds exist for Apple Silicon only.
    depends_on arch: :arm64

    url "https://github.com/akivajp/rigtop/releases/download/v0.38.0/rigtop-v0.38.0-aarch64-apple-darwin.tar.gz"
    sha256 "5848fce77874c471185234011b8ba7dd0ddd45821de3b755d556ba78f83fb8fa"
  end

  on_linux do
    on_intel do
      url "https://github.com/akivajp/rigtop/releases/download/v0.38.0/rigtop-v0.38.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "12cd48b3c2f2d4f55f49265e7a21aa733bdd2da9b45be3900e90f1225d2aa20f"
    end
    on_arm do
      url "https://github.com/akivajp/rigtop/releases/download/v0.38.0/rigtop-v0.38.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "6c5f1b5208309664d887f05205a98958ee72e9f01d5a9d2ff6126c152f78c2c7"
    end
  end

  def install
    bin.install "rigtop"
    # The Linux aarch64 build has the terminal UI only.
    bin.install "rigtop-gui" if File.exist?("rigtop-gui")
  end

  def caveats
    <<~EOS
      Update rigtop with `brew upgrade rigtop`; its own update button
      only points there for a Homebrew install.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/rigtop --version")
  end
end
