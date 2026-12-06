# typed: strict
# frozen_string_literal: true

# Official Homebrew Formula for ShellMind Vision (`shellmind-vision`)
# Verify release provenance with:
#   gh attestation verify <archive> --repo qira-dev/ShellMind-Vision
class ShellmindVision < Formula
  desc "Pure-Rust cross-platform deterministic OS vision, 124-language Gate-0 OCR, SVG parser & A11y MCP platform"
  homepage "https://github.com/qira-dev/ShellMind-Vision"
  version "1.0.1"
  license "Apache-2.0"

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "f43f43697dd03a5d707a7092e09a5dc960758f037dc9472c13124e51ce6d958c"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "73d11d5cd172be33e505ca59a679b45a798efbc146921334b51f9d8493feda09"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "e5ef543feff6be2a5a5ea9774928914152c68c43d255f5f11bce4d842bb7fcbb"
    else
      url "https://github.com/qira-dev/ShellMind-Vision/releases/download/v#{version}/shellmind-vision-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "b7fa9b80826dc84d7bd3aaea72e2ec8b05bba5c1deb60b2ef28a5266efca64ae"
    end
  end

  def install
    bin.install "shellmind-vision"
    generate_completions_from_executable(bin/"shellmind-vision", "completions")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/shellmind-vision --version")
    assert_match "shellmind-vision", shell_output("#{bin}/shellmind-vision completions bash")
  end
end
