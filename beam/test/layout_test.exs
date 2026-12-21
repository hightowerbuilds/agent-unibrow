defmodule Unibrow.LayoutTest do
  use ExUnit.Case, async: true
  alias Unibrow.Layout

  @tag :tmp_dir
  test "only sanitized layout survives a SQLite round trip", %{tmp_dir: dir} do
    urls = [
      "https://example.org/path#fragment",
      "https://user:pass@example.org/",
      "https://example.org/?token=secret",
      "file:///private",
      "javascript:alert(1)",
      "fixture:video"
    ]

    assert :ok ==
             Layout.save(dir, %{
               "urls" => urls,
               "active" => 5,
               "split" => [5, 0],
               "command" => "submit"
             })

    assert {:ok,
            %{
              "urls" => [
                "https://example.org/",
                "about:blank",
                "about:blank",
                "about:blank",
                "about:blank",
                "fixture:video"
              ],
              "active" => 5,
              "split" => [5, 0]
            } = layout, :review} = Layout.load(dir)

    refute Map.has_key?(layout, "command")
    refute File.read!(Path.join(dir, "workspace.sqlite3")) =~ "secret"
  end

  test "rejects corrupt split indices" do
    for split <- [[0, 0], [0, 1, 2], [-1, 0], ["1", 0]] do
      assert {:error, :invalid_layout} ==
               Layout.from_session(%{"urls" => ["a", "b"], "active" => 0, "split" => split})
    end
  end
end
