defmodule Unibrow.Layout do
  @moduledoc """
  The disposable workspace's single-writer SQLite checkpoint. Only layout and
  navigation metadata survive. Callers cannot supply a command or form data.
  """
  @fixtures ~w(fixture:video fixture:quote fixture:chart)
  @limit 100

  # Import the URL, active-index and split-index subset of a Rust Session.
  # Web URLs deliberately retain just the origin. Never migrate the daily
  # profile automatically or open imported web addresses in the local demo.
  def from_session(%{"urls" => urls, "active" => active, "split" => split})
      when is_list(urls) and length(urls) in 1..@limit and is_integer(active) and is_list(split) do
    count = length(urls)

    if active in 0..(count - 1) and length(split) in [0, 2, 3, 4, 5] and Enum.uniq(split) == split and
         Enum.all?(split, &(is_integer(&1) and &1 in 0..(count - 1))) do
      {:ok, %{"urls" => Enum.map(urls, &safe_url/1), "active" => active, "split" => split}}
    else
      {:error, :invalid_layout}
    end
  end

  def from_session(_), do: {:error, :invalid_layout}

  defp safe_url(url) when url in @fixtures, do: url

  defp safe_url(url) when is_binary(url) and byte_size(url) <= 8192 do
    case URI.new(url) do
      {:ok, %URI{scheme: "https", host: host, userinfo: nil, port: 443, query: nil}}
      when is_binary(host) ->
        if Regex.match?(~r/\A[a-zA-Z0-9.-]+\z/, host), do: "https://#{host}/", else: "about:blank"

      _ ->
        "about:blank"
    end
  end

  defp safe_url(_), do: "about:blank"

  def save(root, session) do
    with {:ok, layout} <- from_session(session) do
      hex = layout |> JSON.encode!() |> Base.encode16()

      "" =
        sql(root, """
        BEGIN IMMEDIATE;
        CREATE TABLE IF NOT EXISTS workspace (version INTEGER PRIMARY KEY, layout TEXT, pending TEXT);
        REPLACE INTO workspace VALUES (1,CAST(X'#{hex}' AS TEXT),'review');
        COMMIT;
        """)

      :ok
    end
  end

  def load(root) do
    row = sql(root, "SELECT hex(layout) FROM workspace WHERE version=1 AND pending='review';")

    with {:ok, bytes} <- Base.decode16(String.trim(row)),
         {:ok, layout} <- JSON.decode(bytes),
         {:ok, ^layout} <- from_session(layout) do
      {:ok, layout, :review}
    else
      _ -> {:error, :invalid_layout}
    end
  end

  defp sql(root, statement) do
    {output, 0} =
      System.cmd("sqlite3", [
        "-batch",
        "-bail",
        "-init",
        "/dev/null",
        Path.join(root, "workspace.sqlite3"),
        statement
      ])

    output
  end
end
