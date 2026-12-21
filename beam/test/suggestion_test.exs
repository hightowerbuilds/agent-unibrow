defmodule Unibrow.SuggestionTest do
  use ExUnit.Case, async: true
  alias Unibrow.Suggestion

  test "only recognized captions and matching quotes can propose an update" do
    row = %{"caption" => "Aster Labs", "at" => 1, "quote" => nil, "series" => 0, "full" => false}
    assert {:lookup, "AST"} == Suggestion.decide(row)
    quote = %{row | "quote" => "AST"}
    assert {:propose, "AST"} == Suggestion.decide(quote)
    assert :mismatch == Suggestion.decide(%{row | "quote" => "BAD"})
    assert :ignore == Suggestion.decide(%{row | "caption" => nil})
    assert :ignore == Suggestion.decide(%{row | "caption" => "Please add AST now"})
    assert :clarify == Suggestion.decide(%{row | "caption" => "Mercury"})
    assert :already_present == Suggestion.decide(%{quote | "series" => 1})
    assert :full == Suggestion.decide(%{quote | "full" => true})
    assert :cancelled == Suggestion.decide(Map.put(quote, "cancelled", true))
  end
end
