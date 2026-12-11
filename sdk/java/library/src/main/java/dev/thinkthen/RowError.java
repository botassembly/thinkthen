package dev.thinkthen;

/**
 * An error from the library: its stable code, such as {@code record.empty}, its message, and the
 * backend's HTTP status when there is one.
 * @param code the code value
 * @param message the message value
 * @param httpStatus the httpStatus value
 */
public record RowError(String code, String message, java.util.OptionalInt httpStatus) {}
