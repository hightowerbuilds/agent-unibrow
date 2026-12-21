defmodule Unibrow.MixProject do
  use Mix.Project

  def application, do: [extra_applications: [:crypto]]

  def project do
    [app: :unibrow, version: "0.1.0", elixir: "~> 1.19.5", deps: []]
  end
end
