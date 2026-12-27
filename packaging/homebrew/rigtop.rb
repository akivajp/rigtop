# Homebrew formula for rigtop, installed from the release binaries.
# Kept here and copied to https://github.com/akivajp/homebrew-tap for each
# release (version, URLs and sha256 from SHA256SUMS).
class Rigtop < Formula
  desc "System monitor for workstations, laptops and NAS (terminal UI and native GUI)"
  homepage "https://github.com/akivajp/rigtop"
  version "0.40.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    # Release builds exist for Apple Silicon only.
    depends_on arch: :arm64

    url "https://github.com/akivajp/rigtop/releases/download/v0.40.0/rigtop-v0.40.0-aarch64-apple-darwin.tar.gz"
    sha256 "68007a86dee5b14d3173820f83769d053f02e4cc076f4bd5eb873400baf3498c"
  end

  on_linux do
    on_intel do
      url "https://github.com/akivajp/rigtop/releases/download/v0.40.0/rigtop-v0.40.0-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "a6730d5c594134c76eea52d5d13d34c35d5aa0d6928bb488a37b09af1a2f607f"
    end
    on_arm do
      url "https://github.com/akivajp/rigtop/releases/download/v0.40.0/rigtop-v0.40.0-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "6050d102735843556dad6b60055893226b688ea6621e6f342d5014c26194a42a"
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
