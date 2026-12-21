defmodule Unibrow.Suggestion do
  @moduledoc "Deterministic decisions over typed observations of local fixtures."
  @symbols %{"Aster Labs" => ["AST"], "Mercury" => ["MRC", "MRY"]}

  def decide(%{"cancelled" => true}), do: :cancelled
  def decide(%{"series" => n}) when is_integer(n) and n > 0, do: :already_present
  def decide(%{"full" => true}), do: :full

  def decide(%{"caption" => name, "at" => 1, "quote" => quote}) do
    case Map.get(@symbols, name, []) do
      [] -> :ignore
      [symbol] when quote == nil -> {:lookup, symbol}
      [symbol] when quote == symbol -> {:propose, symbol}
      [_] -> :mismatch
      _ -> :clarify
    end
  end

  def decide(_), do: :ignore
end
